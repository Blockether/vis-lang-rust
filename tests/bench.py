"""Run the native driver benchmark, keeping compilation separate from IPC."""
import os
import subprocess

for level in ('2', '0', '0', '2'):
    print('opt level', level, flush=True)
    subprocess.run(['cargo', 'test', '--release', '--locked', '-j2', '--test', 'isolation',
                    'latency', '--', '--ignored', '--nocapture'], check=True,
                   env=dict(os.environ, VIS_BENCH_OPT_LEVEL=level))
