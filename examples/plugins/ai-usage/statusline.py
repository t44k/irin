#!/usr/bin/env python3
"""Claude Code status line that also feeds the ai-usage oppas plugin.

Claude Code pipes a JSON object to the status line command after each message; for
subscription accounts it includes

  "rate_limits": {"five_hour": {"used_percentage": 23.5, "resets_at": <epoch s>},
                  "seven_day": {...}}

which is saved to ~/.cache/oppas/ai-usage/rate-limits/<name>.json, one file per Claude Code
config dir (CLAUDE_CONFIG_DIR, default ~/.claude), so several accounts are tracked side by
side. Every window in it is kept, whatever its name.

Set it in each config dir's settings.json:

  "statusLine": {"type": "command", "command": "~/.local/share/oppas/plugins/ai-usage/statusline.py"}

  statusline.py                      print a compact status line
  statusline.py -- '<command line>'  pass the same JSON to your own status line command and
                                     print its output instead
"""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

CACHE = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "oppas" / "ai-usage"
RATE_LIMITS = CACHE / "rate-limits"
DEFAULT_DIR = Path.home() / ".claude"


def config_dir(data):
    """The config dir of the Claude Code instance that called us."""
    env = os.environ.get("CLAUDE_CONFIG_DIR")
    if env:
        return Path(os.path.realpath(os.path.expanduser(env)))
    # Otherwise from the transcript: <config dir>/projects/<project>/<id>.jsonl.
    tp = data.get("transcript_path")
    if tp:
        for parent in Path(tp).parents:
            if parent.name == "projects":
                return Path(os.path.realpath(parent.parent))
    return Path(os.path.realpath(DEFAULT_DIR))


def save(data):
    rl = data.get("rate_limits")
    if not isinstance(rl, dict) or not rl:
        return
    cfg = config_dir(data)
    out = {"savedAt": time.time(), "configDir": str(cfg), "model": (data.get("model") or {}).get("display_name")}
    for name, w in rl.items():
        if isinstance(w, dict) and w.get("used_percentage") is not None:
            out[name] = {"used_percentage": w.get("used_percentage"), "resets_at": w.get("resets_at")}
    RATE_LIMITS.mkdir(parents=True, exist_ok=True)
    # ~/.claude -> claude.json, ~/.claude-work -> claude-work.json; the plugin goes by the
    # configDir inside, not the name.
    path = RATE_LIMITS / f"{cfg.name.lstrip('.') or 'claude'}.json"
    tmp = path.with_suffix(f".{os.getpid()}.tmp")
    tmp.write_text(json.dumps(out))
    tmp.replace(path)


def until(epoch):
    s = max(0, int(epoch - time.time()))
    d, h, m = s // 86400, s % 86400 // 3600, s % 3600 // 60
    return f"{d}d{h}h" if d else f"{h}h{m:02d}m"


def default_line(data):
    parts = [(data.get("model") or {}).get("display_name") or "Claude"]
    ctx = (data.get("context_window") or {}).get("used_percentage")
    if ctx is not None:
        parts.append(f"ctx {ctx:.0f}%")
    rl = data.get("rate_limits") or {}
    for name, label in (("five_hour", "5h"), ("seven_day", "7d")):
        w = rl.get(name) or {}
        if w.get("used_percentage") is not None:
            reset = f" ↻{until(w['resets_at'])}" if w.get("resets_at") else ""
            parts.append(f"{label} {w['used_percentage']:.0f}%{reset}")
    return " · ".join(parts)


def main():
    raw = sys.stdin.read()
    try:
        data = json.loads(raw)
    except ValueError:
        data = {}
    try:
        save(data)
    except OSError:
        pass  # never break the status line over the cache

    args = sys.argv[1:]
    if args[:1] == ["--"]:
        args = args[1:]
    if args:
        # A single argument is a shell command line, as in settings.json.
        cmd = args[0] if len(args) == 1 else args
        res = subprocess.run(cmd, shell=len(args) == 1, input=raw, capture_output=True, text=True)
        sys.stdout.write(res.stdout)
    else:
        print(default_line(data))


if __name__ == "__main__":
    main()
