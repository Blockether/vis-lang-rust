"""Measure fresh evcxr drivers and report cold and steady-state latency separately."""
import json
import os
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def measure(binary, level):
    with tempfile.TemporaryDirectory() as work:
        scratch = Path(work) / 'scratch'
        scratch.mkdir()
        env = dict(os.environ, VIS_LANG_RENDEZVOUS=work, EVCXR_TMPDIR=str(scratch), CARGO_BUILD_JOBS='2')
        if level is not None:
            env['CARGO_PROFILE_DEV_OPT_LEVEL'] = level
        answer = Path(work) / 'answer.json'
        began = time.monotonic()
        times = []
        with subprocess.Popen([binary, 'driver'], cwd=work, env=env, stdin=subprocess.PIPE, text=True) as proc:
            try:
                for i, code in enumerate(['', 'let x = 40;', *[f'x + {n}' for n in range(10)]]):
                    request = dict(id=str(i), code=code, op='ping' if not i else 'eval')
                    print(json.dumps(request), file=proc.stdin, flush=True)
                    while True:
                        if answer.exists():
                            result = json.loads(answer.read_bytes())
                            if result['id'] == str(i):
                                assert result['ok'], result
                                if i >= 2:
                                    assert result['value'] == str(40 + i - 2), result
                                break
                        if proc.poll() is not None or time.monotonic() - began > 120:
                            raise RuntimeError('driver exited or timed out')
                        time.sleep(.002)
                    now = time.monotonic()
                    times.append(round(1000 * (now - began)))
                    began = now
            finally:
                proc.stdin.close()
                if proc.poll() is None:
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
        print(level, 'start', times[0], 'binding', times[1], 'warm median', statistics.median(times[2:]), 'ms', times[2:], flush=True)


if __name__ == '__main__':
    for level in ('2', '0', '0', '2'):
        measure(Path('target/release/vis-lang-rust').resolve(), level)
