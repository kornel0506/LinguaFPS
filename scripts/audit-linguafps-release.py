import re, sys, zipfile
from pathlib import Path
patterns = {
    "private key": re.compile(rb"-----BEGIN (?:RSA |EC |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"),
    "provider credential": re.compile(rb"\b(?:github_pat_[A-Za-z0-9_]{35,}|gh[pousr]_[A-Za-z0-9]{30,}|sk-(?:proj-|ant-)?[A-Za-z0-9_-]{35,}|AIza[A-Za-z0-9_-]{35}|(?:AKIA|ASIA)[A-Z0-9]{16})\b"),
    "local Windows profile": re.compile(rb"(?i)[a-z]:[\\/]{1,2}users[\\/]{1,2}(?!(?:runneradmin|public|default)(?:[\\/]|$))[a-z0-9._-]+[\\/]"),
    "local Windows profile (UTF-16)": re.compile(rb"(?i)U\x00s\x00e\x00r\x00s\x00[\\/]\x00(?!(?:r\x00u\x00n\x00n\x00e\x00r\x00a\x00d\x00m\x00i\x00n\x00)[\\/]\x00)(?:[a-z0-9._-]\x00)+[\\/]\x00"),
}
findings = []
def scan(label, data):
    if any(secret in label.lower().split("/")[-1] for secret in ("signing-key.dpapi", ".env.local")):
        findings.append((label, "private file"))
    for name, pattern in patterns.items():
        if pattern.search(data):
            findings.append((label, name))
for root in map(Path, sys.argv[1:]):
    for path in ([root] if root.is_file() else root.rglob("*")):
        if not path.is_file():
            continue
        if path.suffix.lower() == ".zip":
            with zipfile.ZipFile(path) as archive:
                for entry in archive.infolist():
                    if not entry.is_dir():
                        scan(f"{path.name}/{entry.filename}", archive.read(entry))
        else:
            scan(path.name, path.read_bytes())
for label, result in findings:
    print(f"{label}: {result}")
if findings:
    sys.exit(1)
print("Release candidates passed the configured credential and local profile checks.")
