"""Offline structural lint for the PowerShell subset used here, plus docs coverage."""
import re
from pathlib import Path

KIT = Path(__file__).resolve().parent
DOCS = KIT.parents[1] / "docs"
FORBIDDEN = re.compile(
    r"(?i)\b(?:Invoke-(?:Expression|WebRequest|RestMethod|Command)|"
    r"(?:Register|Set|Start|New|Unregister)-ScheduledTask\w*|"
    r"(?:Set|Start|Stop|New|Remove)-Service|Set-ExecutionPolicy|"
    r"Set-ItemProperty|New-ItemProperty|Start-Process|Start-Job|"
    r"Start-Transcript|Get-Credential|Get-Clipboard|Get-Process|"
    r"schtasks|reg|curl|wget|iex|irm|iwr|RunAs|MainWindowTitle|GetWindowText)\b"
)
MARKER = re.compile(
    r"unverified|untested|uncompiled|not (?:yet )?(?:verified|tested|validated)|"
    r"Windows validation (?:remains )?(?:required|outstanding)|"
    r"no Windows build or runtime verification|no host lock|待验证|未验证",
    re.I,
)


def lint(source):
    stack = []
    quote = None
    pairs = {")": "(", "]": "[", "}": "{"}
    i = 0
    while i < len(source):
        char = source[i]
        i += 1
        if char == "`" and quote != "'":
            if i == len(source):
                raise ValueError("dangling escape")
            i += 1
        elif quote:
            if char == quote:
                if source[i:i+1] == quote:
                    i += 1
                else:
                    quote = None
        elif char == "#":
            i = source.find("\n", i)
            if i < 0:
                break
        elif char in "'\"":
            quote = char
        elif char in "([{":
            stack.append(char)
        elif char in pairs and (not stack or stack.pop() != pairs[char]):
            raise ValueError(f"unexpected {char} at offset {i}")
    if quote or stack:
        raise ValueError("unclosed quote or delimiter")
    match = FORBIDDEN.search(source.replace("`", ""))
    if match:
        raise ValueError(f"forbidden command or API {match[0]}")


def markers():
    for path in sorted(DOCS.rglob("*.md")):
        for number, line in enumerate(path.read_text(encoding="utf8").splitlines(), 1):
            if MARKER.search(line):
                yield f"{path.relative_to(DOCS).as_posix()}:{number}"


def main():
    for bad in ["{]", "('x)", '"oops', "Invoke-`WebRequest", "REGISTER-ScheduledTask"]:
        try:
            lint(bad)
        except ValueError:
            continue
        raise SystemExit("lint missed " + bad)
    scripts = sorted(KIT.glob("*.ps1"))
    for name in ("Workspace", "Inventory", "Sensing", "Pipe", "Preview"):
        source = (KIT / f"{name}.ps1").read_text()
        if "[switch]$Execute" not in source or f"Invoke-Validation '{name}' -Execute:$Execute" not in source:
            raise SystemExit(f"{name} lacks explicit execution switch")
    evidence = (KIT / "Evidence.ps1").read_text()
    if "[switch]$Execute" not in evidence or "if (-not $Execute)" not in evidence:
        raise SystemExit("Evidence lacks explicit execution switch")
    for path in scripts:
        try:
            lint(path.read_text())
        except ValueError as error:
            raise SystemExit(f"{path.name}: {error}") from error
    checklist = (KIT / "README.md").read_text(encoding="utf8")
    rows = re.findall(r"^\| ([A-Z]\d+) \| ([^|]+) \| ([^|]+) \|$", checklist, re.M)
    covered = set()
    for step, refs, evidence in rows:
        if len(evidence.strip()) < 30:
            raise SystemExit(f"missing evidence for {step}")
        covered.update(re.findall(r"[\w./-]+\.md:\d+", refs))
    expected = set(markers())
    if not expected or expected != covered:
        raise SystemExit(f"missing {sorted(expected-covered)}, stale {sorted(covered-expected)}")
    print(f"{len(scripts)} scripts, {len(rows)} steps, {len(expected)} marker lines covered")


if __name__ == "__main__":
    main()
