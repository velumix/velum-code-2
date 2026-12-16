"""Opt-in: python backend/tests/desktop_agent_check.py target/debug/vbd.exe.

Runs only against two disposable WinForms windows. Do not move the physical
mouse during the check: cursor equality also detects legitimate user movement.
"""
import ctypes
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

exe = str(Path(sys.argv[1]).resolve())
user32 = ctypes.windll.user32
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
user32.GetForegroundWindow.restype = ctypes.c_void_p

class Point(ctypes.Structure):
    _fields_ = [("x", ctypes.c_long), ("y", ctypes.c_long)]

def state():
    p = Point()
    assert user32.GetCursorPos(ctypes.byref(p))
    return user32.GetForegroundWindow(), p.x, p.y

def call(tool, **args):
    result = subprocess.run([exe, "--velum-desktop-agent"], input=json.dumps({"tool": tool, "args": args}),
                            capture_output=True, encoding="utf-8", timeout=25, check=True)
    return json.loads(result.stdout)

with tempfile.TemporaryDirectory(prefix="velum-desktop-agent-test-") as directory:
    ready = Path(directory) / "ready.json"
    fixture = subprocess.Popen(["powershell.exe", "-NoProfile", "-File", str(Path(__file__).with_name("desktop_agent_fixture.ps1")),
                                "-ReadyFile", str(ready)], creationflags=subprocess.CREATE_NO_WINDOW,
                               stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        for _ in range(100):
            if ready.exists():
                break
            if fixture.poll() is not None:
                raise RuntimeError(fixture.stderr.read().decode(errors="replace"))
            time.sleep(.1)
        ids = json.loads(ready.read_text(encoding="utf-8-sig"))
        time.sleep(.3)
        baseline = state()
        assert baseline[0] == int(ids["user"]), (baseline, ids)
        snapshot = call("native_snapshot", window_id=ids["target"])
        assert "error" not in snapshot, snapshot
        assert state() == baseline, "Snapshot changed foreground/cursor"
        elements = {e["automation_id"]: e for e in snapshot["elements"]}
        assert {"AgentText", "AgentCheck", "AgentButton", "AgentResult"} <= elements.keys(), snapshot
        for name, action in [
            ("AgentText", {"action": "set_value", "text": "Zoë 東京"}),
            ("AgentCheck", {"action": "set_checked", "checked": True}),
            ("AgentCheck", {"action": "set_checked", "checked": True}),
            ("AgentButton", {"action": "invoke"}),
        ]:
            result = call("native_agent_action", window_id=ids["target"], element_id=elements[name]["element_id"], **action)
            assert result.get("performed"), result
            assert result["system_input_used"] is False, result
            assert not result["foreground_changed"], result
            assert not result["system_cursor_changed"], result
            assert state() == baseline, "Background action moved the cursor or foreground"
        snapshot = call("native_snapshot", window_id=ids["target"])
        elements = {e["automation_id"]: e for e in snapshot["elements"]}
        assert elements["AgentText"]["value"] == "Zoë 東京", snapshot
        assert elements["AgentCheck"]["toggle_state"] == 1, snapshot
        assert elements["AgentResult"]["name"] == "Applied: Zoë 東京 / True", snapshot
        unsupported = call("native_agent_action", window_id=ids["target"], element_id=elements["AgentResult"]["element_id"], action="set_value", text="no")
        assert "does not support" in unsupported.get("error", ""), unsupported
        wrong_window = call("native_agent_action", window_id=ids["user"], element_id=elements["AgentButton"]["element_id"], action="invoke")
        assert "stale" in wrong_window.get("error", ""), wrong_window
        assert state() == baseline, "Rejected action moved foreground/cursor"
        capture = os.environ.get("VELUM_AGENT_POINTER_CAPTURE")
        if capture:
            from PIL import ImageGrab
            user32.FindWindowW.restype = ctypes.c_void_p
            request = {"tool": "native_agent_action", "args": {"window_id": ids["target"], "element_id": elements["AgentButton"]["element_id"], "action": "point"}}
            pointer = subprocess.Popen([exe, "--velum-desktop-agent"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
            pointer.stdin.write(json.dumps(request).encode())
            pointer.stdin.close()
            try:
                for _ in range(100):
                    hwnd = user32.FindWindowW("VelumIndependentAgentPointer", None)
                    if hwnd:
                        break
                    time.sleep(.01)
                assert hwnd, "Agent pointer window was not displayed"
                class Rect(ctypes.Structure):
                    _fields_ = [(key, ctypes.c_long) for key in ("left", "top", "right", "bottom")]
                rect = Rect()
                assert user32.GetWindowRect(ctypes.c_void_p(hwnd), ctypes.byref(rect))
                time.sleep(.15)
                Path(capture).parent.mkdir(parents=True, exist_ok=True)
                shot = ImageGrab.grab(bbox=(rect.left-8, rect.top-8, rect.right+8, rect.bottom+8))
                shot.save(capture)
                pixels = shot.convert("RGB").load()
                colors = (pixels[x, y] for y in range(shot.height) for x in range(shot.width))
                assert sum(1 for r, g, b in colors if r < 40 and 150 < g < 230 and b > 190) > 30, "Cyan AI pointer was not visible"
                assert json.loads(pointer.stdout.read()).get("performed")
                assert state() == baseline, "Pointer overlay stole focus or moved system cursor"
            finally:
                pointer.wait(timeout=10)
        print("PASS: background text, checkbox, idempotence, button result, unsupported rejection, window scoping; user cursor/focus unchanged")
    finally:
        fixture.terminate()
        fixture.wait(timeout=10)
