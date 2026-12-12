import re
import sys
import zipfile
from pathlib import Path

source, target = map(Path, sys.argv[1:3])
profile = re.compile(rb"(?i)([a-z]:[\\/]{1,2}users[\\/]{1,2})(?!(?:runneradmin|public|default)(?:[\\/]|$))[a-z0-9._-]+(?=[\\/])")
with zipfile.ZipFile(source) as incoming, zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as outgoing:
    for entry in incoming.infolist():
        data = incoming.read(entry)
        if b"\0" not in data:
            data = profile.sub(rb"\1Public", data)
        outgoing.writestr(entry, data)
