"""Stage only release assets. Never archive a portable installation's data directory."""
from hashlib import file_digest
from pathlib import Path
from sys import argv
from zipfile import ZIP_DEFLATED, ZipFile
import os
import shutil
import tarfile

root = Path(__file__).resolve().parents[1]
src = root / "src-tauri"
release = src / "target/release"
out = src / "target/packages"
out.mkdir(exist_ok=True)
version = (src / "cuda-version.txt").read_text().strip()
cuda = out / f"KotobaLive_CUDA_{version}_x64.tar.xz"
runtime = ["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll"]


def digest(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


if argv[1] == "cuda":
    toolkit = Path(os.environ["CUDA_PATH"])
    with tarfile.open(cuda, "w:xz", preset=6) as archive:
        archive.add(release / "examples/cuda_worker.exe", "cuda_worker.exe")
        for dll in runtime:
            archive.add(toolkit / "bin" / dll, dll)
        archive.add(toolkit / "LICENSE", "NVIDIA-LICENSE.txt")
        archive.add(root / "LICENSE", "LICENSE")
elif argv[1] == "app":
    import json
    app = json.loads((src / "tauri.conf.json").read_text(encoding="utf-8"))["version"]
    base = f"KotobaLive_{app}_x64"
    setup = out / f"{base}-setup.exe"
    portable = out / f"{base}-portable.zip"
    shutil.copyfile(release / "bundle/nsis" / setup.name, setup)
    with ZipFile(portable, "w", ZIP_DEFLATED) as archive:
        folder = portable.stem + "/"
        archive.write(release / "kotobalive.exe", folder + "KotobaLive.exe")
        archive.writestr(folder + "portable", "")
        archive.write(src / "windows/Uninstall.ps1", folder + "Uninstall.ps1")
        for file in [root / "LICENSE", root / "README.md", root / "README_ZH.md",
                     src / "resources/BUILTIN_DICT_LICENSE.md", *(src / "vc-runtime").glob("*.dll")]:
            archive.write(file, folder + file.name)
    with (out / "SHA256SUMS.txt").open("w", encoding="ascii", newline="\n") as sums:
        for file in (setup, portable):
            sums.write(f"{digest(file)}  {file.name}\n")
elif argv[1] != "pin":
    raise SystemExit("Usage: package.py cuda|pin|app")

if argv[1] != "app":
    (src / "target/cuda-pin.txt").write_text(f"{version} {digest(cuda)} {cuda.stat().st_size}")
