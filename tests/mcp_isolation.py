"""Run against an isolated VIS_HOME with the requested extensions installed."""

import itertools
import json
import os
import subprocess
import sys
import tempfile
import time
from contextlib import ExitStack, contextmanager
from pathlib import Path


@contextmanager
def agent(project, db):
    with subprocess.Popen(
        ["vis-agent", "mcp", "serve", "--db", str(db)],
        cwd=project, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    ) as client:
        ids = itertools.count(1)

        def send(**fields):
            print(json.dumps({"jsonrpc": "2.0", **fields}), file=client.stdin, flush=True)

        def call(method, **params):
            key = next(ids)
            send(id=key, method=method, params=params)
            for line in client.stdout:
                reply = json.loads(line)
                if reply.get("id") == key:
                    assert "error" not in reply, reply
                    return reply["result"]
            raise RuntimeError("MCP closed before replying")

        def run(code):
            result = call("tools/call", name="py3", arguments={"code": code})
            assert not result.get("isError"), result
            assert any("PASS" in item.get("text", "") for item in result["content"]), result

        try:
            call("initialize", protocolVersion="2025-06-18", capabilities={},
                 clientInfo={"name": "isolation", "version": "1"})
            send(method="notifications/initialized")
            yield run
        finally:
            client.stdin.close()
            try:
                client.wait(timeout=10)
            except subprocess.TimeoutExpired:
                client.kill()


def probe(lang, a, b):
    label = lang
    bun = lang == "bun"
    if bun:
        lang = "js"
    prefix = {"py": "", "js": "let ", "rs": "let "}[lang]
    for run, n in [(a, 41), (b, 7)]:
        start = time.perf_counter()
        if lang == 'rs' and run is a:
            run("""warm = await rs.repl_start(background=True)
assert warm['state'] == 'warming', warm
assert (await rs.build_status())['active']
assert (await rs.repl_start(background=True))['id'] == warm['id']
assert (await rs.repl_status())['id'] == warm['id']
print('PASS')""")
        elif lang != 'rs':
            run(f"await {lang}.repl_start()\nprint('PASS')")
        if lang != 'rs' or run is a:
            print(label, 'start ms', round(1000 * (time.perf_counter() - start)), flush=True)
        if lang == 'rs' and run is a:
            run("""ready = await rs.repl_start()
assert ready['id'] == warm['id'] and ready['detail'] == 'running', ready
print('PASS')""")
            print(label, 'ready ms', round(1000 * (time.perf_counter() - start)), flush=True)
        if bun:
            run("r = await js.repl_eval(code='Bun.version')\nassert '1.' in r['value'], r\nprint('PASS')")
        elif lang == "js":
            run("r = await js.repl_eval(code='typeof Bun')\nassert 'undefined' in r['value'], r\nprint('PASS')")
        first = time.perf_counter()
        run(f"""r = await {lang}.repl_eval(code='{prefix}marker = {n};')
assert not r.get('error'), r
print('PASS')""")
        print(label, 'binding ms', round(1000 * (time.perf_counter() - first)), flush=True)
        if lang == 'rs':
            run("""live = await rs.repl_start()
assert live['id'] == r['id'] and live['detail'] == 'running', live
r = await rs.repl_eval(code='println!("hello");')
assert r['output'].splitlines()[-1] == 'hello', r
print('PASS')""")
    for run, n in [(a, 41), (b, 7)]:
        start = time.perf_counter()
        run(f"""r = await {lang}.repl_eval(code='marker')
assert r['value'] == '{n}', r
print('PASS')""")
        print(label, 'warm ms', round(1000 * (time.perf_counter() - start)), flush=True)
        run(f"assert not (await {lang}.repl_stop())['is_running']\nprint('PASS')")
    if lang == 'rs':
        a("""warm = await rs.repl_start(background=True)
assert warm['state'] == 'warming', warm
assert (await rs.repl_stop())['state'] == 'stopped'
assert not (await rs.build_status())['active']
print('PASS')""")
    print(label, 'isolated', flush=True)


def check_tools(project, run):
    subprocess.run(['cargo', 'init', '--lib', '--name', 'sample', '--vcs', 'none'],
                   cwd=project, check=True)
    subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=project, check=True)
    path = project / 'src/lib.rs'
    source = 'pub fn f()->bool{true==true}'
    path.write_text(source)
    run("""r = await rs.format(source='fn main(){}')
assert r['source'].strip() == 'fn main() {}' and not r['is_written'], r
r = await rs.format(source='', dry=True)
assert not r['source'].strip() and not r['is_written'], r
r = await rs.format(paths=['src/lib.rs'], dry=True)
assert r['changed'] == ['src/lib.rs'] and not r['is_written'], r
print('PASS')""")
    assert path.read_text() == source
    run("""r = await rs.format(paths='src/lib.rs')
assert r['changed'] == ['src/lib.rs'] and r['is_written'], r
r = await rs.format(paths=['src/lib.rs'])
assert r['unchanged'] == ['src/lib.rs'] and not r['is_written'], r
r = await rs.check(package='sample')
assert not r['is_clean'] and any(d['rule'].startswith('clippy::') for d in r['diagnostics']), r
status=await rs.repl_status()
assert status['state'] in ('warming','ready') and status['is_running'], status
assert status['state'] in status['text'], status
print('PASS')""")
    assert path.read_text() != source
    print('rustfmt and clippy passed', flush=True)
    path.write_text('pub fn answer() -> i32 { 42 }\n#[test] fn works() { assert_eq!(answer(), 42); }')
    run("""unknown = await rs.run_tests(package='sample')
assert unknown['passed'] == 1 and not unknown['is_passed'], unknown
assert 'Cannot verify checkout stability' in unknown['output'], unknown
print('PASS')""")
    subprocess.run(['git', 'init', '-q'], cwd=project, check=True)
    (project / '.gitignore').write_text('/target/\n')
    subprocess.run(['git', 'add', '.'], cwd=project, check=True)
    subprocess.run(['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
                    'commit', '-qm', 'sample'], cwd=project, check=True)
    run("""w = await rs.workspace()
assert w['packages'][0]['libraries'] == ['sample'], w
c = await rs.check(workspace=True)
assert c['errors'] == 0, c
t = await rs.run_tests(package='sample', keyword='works', exact=True)
assert t['passed'] == 1 and t['is_passed'], t
assert t['passed']==1 and 'passed' in t['text'], t
b = await rs.build(package='sample')
assert b['is_built'] and b['artifacts'], b
status=await rs.repl_status()
assert status['state'] in ('warming','ready') and status['is_running'], status
assert status['state'] in status['text'], status
print('PASS')""")
    print('cargo workspace/check/test/build passed',flush=True)
    run("""r = await rs.repl_eval(code='sample::answer()')
assert r['value'] == '42', r
r = await rs.repl_eval(code='sample::answer() + 1')
assert r['value'] == '43', r
stopped=await rs.repl_stop()
assert stopped['state']=='stopped', stopped
print('PASS')""")
    print('project imports passed',flush=True)
    member = project / 'helper'
    (member / 'src').mkdir(parents=True)
    (member / 'Cargo.toml').write_text('[package]\nname="helper-lib"\nversion="0.1.0"\nedition="2021"\n[features]\nextra=[]\n')
    (member / 'src/lib.rs').write_text('#[cfg(feature="extra")] pub fn add(x:i32) -> i32 {x+1}')
    with (project / 'Cargo.toml').open('a') as manifest:
        manifest.write('\n[dependencies.renamed]\npackage="helper-lib"\npath="helper"\nfeatures=["extra"]\n[workspace]\nmembers=["helper"]\n')
    subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=project, check=True)
    run("""w=await rs.workspace()
assert {p['name'] for p in w['packages']} == {'helper-lib','sample'}, w
r=await rs.repl_eval(code='renamed::add(41)')
assert r['value']=='42',r
stopped=await rs.repl_stop()
assert stopped['state']=='stopped', stopped
print('PASS')""")
    path.write_text('#[test] fn broken(){ panic!("expected failure"); }')
    run("""t=await rs.run_tests(package='sample')
assert not t['is_passed'] and t['failed']==1 and t['failures'][0]['test']=='broken', t
print('PASS')""")
    path.write_text('fn broken() {let _: bool = 1;}')
    run("""c=await rs.check(package='sample')
assert c['errors'] and c['diagnostics'][0]['rule']=='E0308', c
print('PASS')""")
    print('workspace alias, features, failing tests and diagnostics passed',flush=True)


def coordination(project, a, b):
    def git(*args):
        subprocess.run(['git', *args], cwd=project, check=True, stdout=subprocess.DEVNULL)

    (project / '.gitignore').write_text('/target/\n')
    (project / 'Cargo.toml').write_text('[workspace]\nresolver = "3"\nmembers = ["base", "client", "other"]\n')
    for name in ['base', 'client', 'other']:
        src = project / name / 'src'
        src.mkdir(parents=True)
        manifest = f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2024"\n'
        if name == 'client':
            manifest += '[dependencies]\nbase={path="../base"}\n'
        src.parent.joinpath('Cargo.toml').write_text(manifest)
        src.joinpath('lib.rs').write_text({
            'base': '#[test] fn works() {}',
            'client': '#[test] fn uses_base() {}',
            'other': '#[test] fn must_not_run() { panic!("unrelated"); }',
        }[name])
    subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=project, check=True)
    git('init')
    git('add', '.')
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '-m', 'fixture')
    # A passing test that edits its own input cannot certify any scope.
    (project / 'other/src/lib.rs').write_text('#[test] fn works() {}')
    (project / 'base/src/lib.rs').write_text(
        '#[test] fn mutate() { let path = "src/lib.rs"; '
        'std::fs::write(path, std::fs::read_to_string(path).unwrap() + " ").unwrap(); }')
    b("""for selection in [{'workspace': True}, {'package': 'base'}, {'affected': True}]:
    tests = await rs.run_tests(**selection)
    assert tests['passed'] and not tests['is_passed'], tests
    assert 'Checkout changed' in tests['output'], tests
print('PASS')""")
    # The final file hash matches, but the test observed different inputs.
    (project / 'base/src/lib.rs').write_text(
        '#[test] fn transient() { let path = "src/lib.rs"; '
        'let original = std::fs::read(path).unwrap(); '
        'std::fs::write(path, "// transient").unwrap(); '
        'std::thread::sleep(std::time::Duration::from_secs(2)); '
        'assert_eq!(std::fs::read_to_string(path).unwrap(), "// transient"); '
        'std::fs::write(path, original).unwrap(); }')
    b("""tests = await rs.run_tests(package='base')
assert tests['passed'] == 1 and not tests['is_passed'], tests
assert 'Checkout changed' in tests['output'], tests
print('PASS')""")
    git('restore', '.')
    b("""for selection in [{'package': 'base'}, {'package': 'client'}]:
    tests = await rs.run_tests(**selection)
    assert tests['passed'] == 1 and tests['is_passed'], tests
print('PASS')""")
    a("""clean = await rs.affected()
assert clean['complete'] and clean['paths'] == [], clean
r = await rs.repl_eval(code='let marker = 41;')
assert not r['error'], r
keep = await rs.repl_refresh()
assert keep['freshness'] == 'current' and not keep['restarted'], keep
print('PASS')""")
    b("""r = await rs.repl_eval(code='let marker = 7;')
assert not r['error'], r
print('PASS')""")
    (project / 'base/src/lib.rs').write_text('#[test] fn changed() {}')
    b("""scope = await rs.affected()
assert scope['complete'] and not scope['workspace'], scope
assert scope['packages'] == ['base', 'client'] and scope['paths'] == ['base/src/lib.rs'], scope
tests = await rs.run_tests(affected=True)
assert tests['passed'] == 2 and tests['is_passed'], tests
queue = await rs.build_status()
assert not queue['active'] and not queue['waiting'], queue
print('PASS')""")
    a("""stale = await rs.repl_refresh()
assert stale['freshness'] == 'changed' and not stale['restarted'], stale
r = await rs.repl_eval(code='marker')
assert r['value'] == '41' and 'Checkout changed' in r['output'], r
fresh = await rs.repl_refresh(restart=True)
assert fresh['restarted'] and fresh['freshness'] == 'current', fresh
r = await rs.repl_eval(code='marker')
assert r['error'], r
print('PASS')""")
    b("""r = await rs.repl_eval(code='marker')
assert r['value'] == '7', r
print('PASS')""")
    # Commit an undeclared edge. Only base changes after this commit.
    (project / 'other/src/lib.rs').write_text('include!("../../base/src/lib.rs");\n#[test] fn hidden() { assert!(value()); }')
    (project / 'base/src/lib.rs').write_text('pub fn value() -> bool { true }')
    git('add', '.')
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.com', 'commit', '-m', 'hidden dependency')
    b("""changes = await rs.watch_changes(since=scope['revision'], timeout=0)
assert changes['sequence'] > scope['sequence'], changes
print('PASS')""")
    a("""stale = await rs.repl_refresh()
assert stale['freshness'] == 'changed', stale
print('PASS')""")
    (project / 'base/src/lib.rs').write_text('pub fn value() -> bool { false }')
    b("""scope = await rs.affected()
assert scope['workspace'], scope
tests = await rs.run_tests(affected=True)
assert not tests['is_passed'] and tests['failed'] == 1, tests
print('PASS')""")
    lock = project / 'Cargo.lock'
    lock.unlink()
    b("""scope = await rs.affected()
assert scope['workspace'], scope
print('PASS')""")
    assert not lock.exists()
    print('affected scope and refresh consent passed across Rust sessions', flush=True)


if __name__ == '__main__':
    home = Path(os.environ['VIS_HOME']).resolve()
    for lang in sys.argv[1:] or ['rs']:
        with tempfile.TemporaryDirectory() as project, ExitStack() as stack:
            agents = [stack.enter_context(agent(project, home / 'probe.db')) for _ in range(2)]
            for run in agents:
                run("print('PASS')")  # Boot the Vis session outside the timed section.
            if lang == 'coordination':
                coordination(Path(project), *agents)
            elif lang == 'checks':
                check_tools(Path(project), agents[0])
            else:
                if lang == 'bun':
                    (Path(project) / 'bun.lock').write_text('{}')
                probe(lang, *agents)
