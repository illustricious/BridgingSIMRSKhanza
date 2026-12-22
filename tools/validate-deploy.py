"""Validate deploy scripts without executing service changes (run on Linux before build)."""
import ast
import pathlib
import re
import subprocess

root = pathlib.Path(__file__).resolve().parents[1]
script = root / 'deploy' / 'ganti-service-linux.sh'
raw = script.read_bytes()
text = raw.decode('utf-8')
if b'\r' in raw or text.startswith('\ufeff'):
    raise SystemExit('Shell script must use LF without BOM')
blocks = re.findall(r"<<'PY'\n(.*?)\nPY(?:\n|$)", text, re.S)
if len(blocks) != 3:
    raise SystemExit('Expected three embedded Python blocks')
for i, code in enumerate(blocks, 1):
    ast.parse(code, filename=f'embedded-deploy-{i}.py')
subprocess.run(['sh', '-n', str(script)], check=True)
subprocess.run(['sh', '-n', str(root / 'tools' / 'package-linux.sh')], check=True)
subprocess.run(['sh', '-n', str(root / 'deploy' / 'preflight-linux.sh')], check=True)
subprocess.run(['sh', '-n', str(root / 'deploy' / 'build-linux.sh')], check=True)
subprocess.run(['bash', '-n', str(root / 'deploy' / 'run-upgrade-logged.sh')], check=True)
print('PASS: shell syntax and all embedded Python blocks; no service was changed.')
