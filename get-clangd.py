"""Fetch the exact clangd build Kasi ships with, and refuse any other file.

clangd is part of LLVM (Apache 2.0 with LLVM exceptions). The wheel comes from PyPI."""
import hashlib, pathlib, subprocess, sys, zipfile

NAME = "clangd-22.1.1-py2.py3-none-win_amd64.whl"
SHA256 = "88f3a1b28cba6a714e97cf74ae749eb2f965bfd24e69fa17e8f0b6dba67cfee6"

out = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else "dist/Kasi/clangd")
tmp = pathlib.Path("target/clangd-download")
subprocess.run([sys.executable, "-m", "pip", "download", "--no-deps", "--only-binary=:all:",
                "--platform", "win_amd64", "--dest", str(tmp), "clangd==22.1.1"], check=True)
data = (tmp / NAME).read_bytes()
got = hashlib.sha256(data).hexdigest()
if got != SHA256:
    sys.exit(f"clangd download does not match the expected file ({got}). Stopping.")
prefix = "clangd/data/"
with zipfile.ZipFile(tmp / NAME) as z:
    for i in z.infolist():
        if i.filename.startswith(prefix) and not i.is_dir():
            to = (out / i.filename[len(prefix):]).resolve()
            if out.resolve() not in to.parents:
                sys.exit("unexpected path in the download")
            to.parent.mkdir(parents=True, exist_ok=True)
            to.write_bytes(z.read(i))
print("clangd is in", out)
