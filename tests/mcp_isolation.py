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
assert warm['detail'] == 'warming', warm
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
assert r['output'].strip() == 'hello', r
print('PASS')""")
    for run, n in [(a, 41), (b, 7)]:
        start = time.perf_counter()
        run(f"""r = await {lang}.repl_eval(code='marker')
assert r['value'] == '{n}', r
print('PASS')""")
        print(label, 'warm ms', round(1000 * (time.perf_counter() - start)), flush=True)
        run(f"assert not (await {lang}.repl_stop())['is_running']\nprint('PASS')")
    print(label, 'isolated', flush=True)


def check_tools(project, run):
    subprocess.run(['cargo', 'init', '--lib', '--name', 'sample', '--vcs', 'none'],
                   cwd=project, check=True)
    subprocess.run(['cargo', 'generate-lockfile', '--offline'], cwd=project, check=True)
    path = project / 'src/lib.rs'
    source = 'pub fn f()->bool{true==true}'
    path.write_text(source)
    run("""r = await rs.format_code(source='fn main(){}')
assert r['source'].strip() == 'fn main() {}', r
r = await rs.format_code(path='src/lib.rs')
assert r['changed'] and not r['is_written'], r
print('PASS')""")
    assert path.read_text() == source
    run("""r = await rs.format_code(path='src/lib.rs', is_written=True)
assert r['is_written'], r
r = await rs.lint_code(package='sample')
assert not r['is_clean'] and any(d['rule'].startswith('clippy::') for d in r['diagnostics']), r
assert not (await rs.repl_status())['is_running']
print('PASS')""")
    assert path.read_text() != source
    print('rustfmt and clippy passed', flush=True)


if __name__ == '__main__':
    home = Path(os.environ['VIS_HOME']).resolve()
    with tempfile.TemporaryDirectory() as project, ExitStack() as stack:
        agents = [stack.enter_context(agent(project, home / 'probe.db')) for _ in range(2)]
        for run in agents:
            run("print('PASS')")  # Boot the Vis session outside the timed section.
        for lang in sys.argv[1:] or ['rs']:
            if lang == 'checks':
                check_tools(Path(project), agents[0])
                continue
            lock = Path(project) / 'bun.lock'
            if lang == 'bun':
                lock.write_text('{}')
            probe(lang, *agents)
            if lang == 'bun':
                lock.unlink()
