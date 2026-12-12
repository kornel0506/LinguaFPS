import sys
import zipfile
from pathlib import Path

root = Path(sys.argv[1]).resolve()
target = Path(sys.argv[2]).resolve()
if target.is_relative_to(root):
    raise SystemExit("Source ZIP must be outside the input tree")

entries = set()
with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED, compresslevel=3) as archive:
    for name in sys.argv[3:]:
        item = root / name
        if not item.resolve().is_relative_to(root) or not item.exists():
            raise SystemExit(f"Invalid source archive input: {name}")
        for path in sorted(item.rglob("*")) if item.is_dir() else [item]:
            if path.is_file() and not path.is_symlink() and path not in entries:
                entries.add(path)
                archive.write(path, path.relative_to(root).as_posix())
