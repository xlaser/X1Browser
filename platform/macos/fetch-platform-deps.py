#!/usr/bin/env python3
"""解析 Chromium DEPS，提取 mac/arm64 平台的 cipd 包与 GCS 对象，批量下载。

tarball 为 Linux 打包，平台工具（cpython3/ninja/libclang 等）都是 Linux 版。
此脚本按 host_os=mac/host_cpu=arm64 条件筛选，用 cipd/curl（经代理）补齐。
用法: python3 fetch-platform-deps.py [--dry-run]
"""
import os, sys, subprocess, urllib.request, tarfile, shutil

SRC = '/Volumes/Develop/chromium/src'
PROXY = 'socks5h://127.0.0.1:1080'
os.chdir(SRC)

ns = {'Str': lambda s: s}
class Var:
    """DEPS 的 Var()：延迟到调用时查 vars（vars 在文件开头已定义）"""
    def __init__(self, k):
        self.k = k
        self.v = ns.get('vars', {}).get(k, '')
    def __str__(self): return str(self.v)
    def __add__(self, o): return str(self.v) + str(o)
    def __radd__(self, o): return str(o) + str(self.v)
ns['Var'] = Var

text = open('DEPS').read()
exec(compile(text, 'DEPS', 'exec'), ns)
VARS = ns['vars']
DEPS = ns['deps']

def resolve(v):
    return VARS.get(v.k, '') if isinstance(v, Var) else v

# gclient 条件求值上下文（缺失变量默认 False）
from collections import defaultdict
class Ctx(dict):
    def __missing__(self, k): return False
ctx = Ctx(host_os='mac', host_cpu='arm64', non_git_source=True,
          checkout_android=False, checkout_ios=False, checkout_fuchsia=False,
          build_with_chromium_ios=False)

def cond_ok(c):
    if not c: return True
    try: return bool(eval(c, {'__builtins__': {}}, ctx))
    except Exception as e:
        print(f'  [warn] condition 求值失败: {c!r} ({e})，跳过'); return False

pkgs, objs = [], []
for path, info in DEPS.items():
    if not isinstance(info, dict): continue
    if not cond_ok(info.get('condition')): continue
    rel = path[4:] if path.startswith('src/') else path   # 去 src/ 前缀
    for p in info.get('packages', []) or []:
        pkgs.append((rel, resolve(p['package']).replace('${{platform}}', 'mac-arm64'),
                     resolve(p['version'])))
    if info.get('dep_type') == 'gcs':
        bucket = resolve(info.get('bucket'))
        for o in info.get('objects', []) or []:
            objs.append((rel, bucket, o['object_name'], o.get('output_file')))

dry = '--dry-run' in sys.argv
print(f'需要: cipd 包 {len(pkgs)} 个, GCS 对象 {len(objs)} 个\n')

# ---- cipd：按 root 分组，每组一个 ensure 文件 ----
by_root = defaultdict(list)
for rel, pkg, ver in pkgs:
    by_root[rel].append((pkg, ver))

env = dict(os.environ, HTTPS_PROXY=PROXY, HTTP_PROXY=PROXY,
           DEPOT_TOOLS_UPDATE='0', PATH='/Volumes/Develop/depot_tools:' + os.environ['PATH'])

for rel, items in sorted(by_root.items()):
    missing = [i for i in items if not os.path.exists(os.path.join(rel, '.cipd'))]
    status = '已有' if not missing else f'下载 {len(missing)}'
    print(f'[cipd] {rel}: {status}')
    for pkg, ver in items: print(f'        {pkg} @ {ver}')
    if dry or not missing: continue
    os.makedirs(rel, exist_ok=True)
    ensure = '/tmp/ensure.txt'
    with open(ensure, 'w') as f:
        f.write('\n'.join(f'{p} {v}' for p, v in items))
    r = subprocess.run(['cipd', 'ensure', '-root', rel, '-ensure-file', ensure],
                       env=env, capture_output=True, text=True)
    if r.returncode: print('  [ERR]', r.stderr.strip()[-300:])

# ---- GCS：curl 续传下载 + 解压 ----
for rel, bucket, obj, out in objs:
    marker = os.path.join(rel, out or '')
    if os.path.exists(marker) and os.path.getsize(marker) > 0:
        print(f'[gcs]  {rel}: 已有 {out}'); continue
    url = f'https://storage.googleapis.com/{bucket}/{obj}'
    print(f'[gcs]  {rel}: 下载 {obj}')
    if dry: continue
    os.makedirs(rel, exist_ok=True)
    tmp = os.path.join('/tmp', os.path.basename(obj))
    for attempt in range(8):
        r = subprocess.run(['curl', '-s', '-C', '-', '--retry', '3',
                            '--socks5-hostname', '127.0.0.1:1080', '-o', tmp, url])
        if r.returncode == 0: break
    if r.returncode: print('  [ERR] 下载失败'); continue
    if obj.endswith('.tar.xz') or obj.endswith('.tar.gz'):
        mode = 'r:xz' if obj.endswith('.xz') else 'r:gz'
        with tarfile.open(tmp, mode) as tf: tf.extractall(rel)
    else:
        shutil.copy(tmp, os.path.join(rel, out or os.path.basename(obj)))
    os.remove(tmp)

print('\n完成' if not dry else '\n[dry-run] 未下载')