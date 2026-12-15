"""Render the built-in cursor shapes to app/src-tauri/cursors/shape-<Role>.png.

Runs tools/cursor-shapes.html in headless Edge and saves the data URLs it prints.
Usage: python tools/cursor-shapes.py
"""
import base64
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parent.parent
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
OUT = ROOT / "app" / "src-tauri" / "cursors"

html = (ROOT / "tools" / "cursor-shapes.html").as_uri()
dom = subprocess.run(
    [EDGE, "--headless", "--disable-gpu", "--virtual-time-budget=5000", "--dump-dom", html],
    capture_output=True, text=True, check=True,
).stdout
shapes = re.findall(r'<pre data-role="(\w+)">data:image/png;base64,([A-Za-z0-9+/=]+)</pre>', dom)
if len(shapes) != 12:
    raise SystemExit(f"expected 12 shapes, got {len(shapes)}")
OUT.mkdir(parents=True, exist_ok=True)
for role, b64 in shapes:
    (OUT / f"shape-{role}.png").write_bytes(base64.b64decode(b64))
    print("wrote", f"shape-{role}.png")
