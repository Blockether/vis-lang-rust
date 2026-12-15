"""Run against an isolated VIS_HOME with the requested extensions installed."""

import itertools
import json
import os
import subprocess
import sys
import tempfile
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
    prefix = {"py": "", "js": "let ", "rs": "let "}[lang]
    for run, n in [(a, 41), (b, 7)]:
        run(f"""await {lang}.repl_start()
r = await {lang}.repl_eval(code='{prefix}marker = {n};')
assert not r.get('error'), r
print('PASS')""")
    for run, n in [(a, 41), (b, 7)]:
        run(f"""r = await {lang}.repl_eval(code='marker')
assert r['value'] == '{n}', r
print('PASS')""")
        run(f"assert not (await {lang}.repl_stop())['is_running']\nprint('PASS')")
    print(lang, 'isolated')


if __name__ == '__main__':
    home = Path(os.environ['VIS_HOME']).resolve()
    with tempfile.TemporaryDirectory() as project, ExitStack() as stack:
        agents = [stack.enter_context(agent(project, home / 'probe.db')) for _ in range(2)]
        for lang in sys.argv[1:] or ['rs']:
            probe(lang, *agents)
