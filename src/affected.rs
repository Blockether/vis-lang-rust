//! Map the gateway's checkout snapshot to a safe Cargo test scope.
use crate::{checks::directory, tools::row};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use vis_extension::{CallContext, Error, ExtensionArgs, HandlerFuture, Tool, schemars};
use vis_lang::{Affected, run};

#[derive(Debug, Default, Deserialize, ExtensionArgs)]
struct Args {
    /// Crate or workspace directory, relative to the session root.
    #[serde(default)]
    cwd: String,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct Plan {
    pub revision: String,
    pub paths: Vec<String>,
    pub complete: bool,
    /// Run all workspace members rather than a subset.
    pub workspace: bool,
    /// Workspace members to test, including dependents.
    pub packages: Vec<String>,
    /// Why the selection widened, or why there are no packages to run.
    pub reason: &'static str,
}

pub(crate) async fn plan(cx: &CallContext, cwd: &Path) -> Result<Plan, Error> {
    let Affected {
        revision,
        paths,
        complete,
    } = vis_lang::affected(cx).await?;
    let mut plan = Plan {
        revision,
        paths,
        complete,
        workspace: false,
        packages: Vec::new(),
        reason: "",
    };
    if !plan.complete {
        plan.widen("The checkout snapshot is incomplete.");
    } else if plan.paths.is_empty() {
        plan.reason = "No changed paths; Cargo was not run.";
    } else {
        let root = directory(cx, "").await?;
        let root = root.canonicalize().unwrap_or(root);
        let result = run(
            cx,
            [
                "cargo",
                "metadata",
                "--format-version=1",
                "--offline",
                "--all-features",
            ],
        )
        .cwd(cwd)
        .await?;
        let scope = result
            .is_ok()
            .then(|| serde_json::from_str::<Value>(&result.out).ok())
            .flatten();
        match scope
            .as_ref()
            .and_then(|meta| packages(meta, &root, &plan.paths))
        {
            Some(packages) if !packages.is_empty() => plan.packages = packages,
            Some(_) => plan.widen("No workspace members matched the changed paths."),
            None => plan.widen("Cargo could not safely narrow the changed paths to packages."),
        }
    }
    Ok(plan)
}

impl Plan {
    fn widen(&mut self, reason: &'static str) {
        self.workspace = true;
        self.reason = reason;
    }
}

/// Resolve all features so optional, dev and target-specific local edges all count.
fn packages(meta: &Value, root: &Path, paths: &[String]) -> Option<Vec<String>> {
    let members = meta["workspace_members"]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<BTreeSet<_>>>()?;
    let workspace_root = Path::new(meta["workspace_root"].as_str()?);
    let mut local = BTreeMap::new();
    for pkg in meta["packages"].as_array()? {
        if pkg["source"].is_null() {
            let id = pkg["id"].as_str()?;
            let dir = Path::new(pkg["manifest_path"].as_str()?).parent()?;
            if local.insert(dir, (id, pkg["name"].as_str()?)).is_some() {
                return None;
            }
        }
    }
    let mut marked = BTreeSet::new();
    for path in paths {
        let file = root.join(path);
        let (dir, (id, _)) = local
            .iter()
            .filter(|(dir, _)| file.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())?;
        let relative = file.strip_prefix(dir).ok()?;
        // Limit narrow runs to conventional Rust source. Shared assets, build
        // scripts, Cargo input and former package directories can affect any member.
        if *dir == workspace_root
            || relative.extension()?.to_str()? != "rs"
            || !["src", "tests", "examples", "benches"]
                .iter()
                .any(|prefix| relative.starts_with(prefix))
        {
            return None;
        }
        marked.insert(*id);
    }
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    let mut resolved = BTreeSet::new();
    for node in meta["resolve"]["nodes"].as_array()? {
        let id = node["id"].as_str()?;
        resolved.insert(id);
        for dependency in node["dependencies"].as_array()? {
            reverse.entry(dependency.as_str()?).or_default().push(id);
        }
    }
    if !members.is_subset(&resolved) || !marked.is_subset(&resolved) {
        return None;
    }
    let mut queue: Vec<_> = marked.iter().copied().collect();
    while let Some(id) = queue.pop() {
        for &dependent in reverse.get(id).into_iter().flatten() {
            if marked.insert(dependent) {
                queue.push(dependent);
            }
        }
    }
    Some(
        local
            .values()
            .filter(|(id, _)| members.contains(id) && marked.contains(id))
            .map(|(_, name)| (*name).to_owned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    )
}

pub struct ToolImpl;
impl Tool for ToolImpl {
    fn id(&self) -> &'static str {
        "affected"
    }
    fn namespace(&self) -> Option<&'static str> {
        Some("rs")
    }
    fn declaration(&self) -> vis_extension::Result<Value> {
        row::<Args, Plan>(
            self.id(),
            "List changed paths, their revision and the affected Cargo packages. When the scope is uncertain, select the whole workspace.",
            json!({"label":"Find affected Rust packages","presenter":"generic"}),
            "observation",
        )
    }
    fn call<'a>(&'a self, cx: &'a CallContext, given: Value) -> HandlerFuture<'a> {
        Box::pin(async move {
            let args: Args = vis_extension::decode_args(given)?;
            let cwd = directory(cx, &args.cwd).await?;
            vis_lang::acquire_build(cx, false).await?;
            crate::encoded(plan(cx, &cwd).await?)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Value {
        let pkgs = [
            ("a", "/r/a"),
            ("b", "/r/b"),
            ("c", "/r/c"),
            ("independent", "/r/other"),
        ];
        json!({"workspace_root":"/r", "workspace_members":["a","c","independent"],
            "packages":pkgs.map(|(name,dir)| json!({"name":name,"id":name,"manifest_path":format!("{dir}/Cargo.toml"),"source":null})),
            "resolve":{"nodes":[
                {"id":"a","dependencies":[]},{"id":"b","dependencies":["a"]},
                {"id":"c","dependencies":["b"]},{"id":"independent","dependencies":[]}
            ]}
        })
    }

    #[test]
    fn closes_over_non_members_and_both_sides_of_a_rename() {
        let select = |paths: &[&str]| {
            packages(
                &graph(),
                Path::new("/r"),
                &paths.iter().map(|p| (*p).into()).collect::<Vec<_>>(),
            )
        };
        assert_eq!(select(&["a/src/deleted.rs"]).unwrap(), ["a", "c"]);
        assert_eq!(
            select(&["a/src/old.rs", "other/tests/new.rs"]).unwrap(),
            ["a", "c", "independent"]
        );
        assert_eq!(select(&["b/src/lib.rs"]).unwrap(), ["c"]);
        assert_eq!(select(&["other/src/lib.rs"]).unwrap(), ["independent"]);
        for path in [
            "Cargo.lock",
            "a/build.rs",
            "a/Cargo.toml",
            "a/src/data.txt",
            "removed/src/lib.rs",
            "shared.rs",
        ] {
            assert_eq!(select(&[path]), None, "{path}");
        }
    }
}
