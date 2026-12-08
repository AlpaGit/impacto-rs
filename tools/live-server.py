#!/usr/bin/env python3
"""Live local server for the web build of impacto-rs.

Follows a git ref (master by default). When it moves, the server checks it out in a separate
worktree, runs `web/build.sh <out-dir>`, then tells every open page to reload (Server-Sent
Events). It serves the last good build at `/` and the prepared game pack at `/pack/`.

The pack holds the user's own game files: it is served on 127.0.0.1 only unless --host says
otherwise, and must never be committed or published.

    python tools/live-server.py --pack D:/sg0-webpack
"""

import argparse
import json
import mimetypes
import shutil
import subprocess
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

MIME = {
    ".wasm": "application/wasm",
    ".js": "text/javascript",
    ".mjs": "text/javascript",
    ".json": "application/json",
    ".html": "text/html; charset=utf-8",
    ".css": "text/css",
    ".mp4": "video/mp4",
    ".ico": "image/x-icon",
}
LIVE_TAG = b'<script src="/__live.js"></script>'

# Reloads the page when a new build is served; shows a small badge while building or failing.
LIVE_JS = b"""(() => {
  const badge = document.createElement('div');
  badge.style.cssText = 'position:fixed;right:8px;bottom:8px;z-index:2147483647;padding:4px 10px;'
    + 'border-radius:6px;font:12px system-ui,sans-serif;color:#fff;background:#333c;display:none';
  document.addEventListener('DOMContentLoaded', () => document.body.appendChild(badge));
  let served;
  const events = new EventSource('/__events');
  events.onmessage = (e) => {
    const s = JSON.parse(e.data);
    if (served === undefined) served = s.served;
    else if (s.served !== served) { location.reload(); return; }
    const text = { building: 'Construction de ' + s.rev + '...', failed: 'Build en echec : ' + s.message }[s.status];
    badge.textContent = text || '';
    badge.style.display = text ? 'block' : 'none';
    badge.style.background = s.status === 'failed' ? '#a11c' : '#333c';
  };
})();
"""

STATUS_PAGE = """<!doctype html>
<html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>impacto-rs : en direct</title>
<style>
 body{margin:0;padding:24px;font:15px/1.5 system-ui,sans-serif;background:#111418;color:#dde}
 h1{font-size:20px;margin:0 0 4px} .muted{color:#889} pre{white-space:pre-wrap;background:#1b2026;padding:12px;border-radius:6px;font-size:12px}
 .status{display:inline-block;padding:2px 10px;border-radius:12px;background:#2a3440;margin:12px 0}
 .failed{background:#5a1f24} .building{background:#4a4220} .ok{background:#1f4a2c}
 ul{padding-left:18px} li{font-family:ui-monospace,monospace;font-size:13px}
</style></head><body>
<h1>impacto-rs : STEINS;GATE 0, version web en direct</h1>
<div class="muted">Cette page se met à jour toute seule, et laisse la place au jeu dès qu'une version web est construite.</div>
<div id="status" class="status">...</div>
<p id="message"></p>
<h2 style="font-size:16px">Dernières avancées</h2>
<ul id="commits"></ul>
<pre id="log" hidden></pre>
<script>
const label = {starting:'Démarrage', waiting:'En attente de la version web', building:'Construction', ok:'À jour', failed:'Échec du build'};
let served;
new EventSource('/__events').onmessage = (e) => {
  const s = JSON.parse(e.data);
  if (served === undefined) served = s.served;
  else if (s.served !== served && location.pathname === '/') { location.reload(); return; }
  const st = document.getElementById('status');
  st.textContent = (label[s.status] || s.status) + (s.rev ? ' : ' + s.rev : '');
  st.className = 'status ' + s.status;
  document.getElementById('message').textContent = s.message;
  const ul = document.getElementById('commits');
  ul.replaceChildren(...s.commits.map(c => Object.assign(document.createElement('li'), {textContent: c})));
  const log = document.getElementById('log');
  log.hidden = !s.log; log.textContent = s.log;
};
</script>
</body></html>
""".encode()


class State:
    """What the pages show; every change wakes the open event streams."""

    def __init__(self):
        self.cond = threading.Condition()
        self.version = 0
        self.dist = None
        self.data = {"status": "starting", "rev": "", "served": "", "message": "", "log": "", "commits": []}

    def update(self, dist=None, **changes):
        with self.cond:
            if dist is not None:
                self.dist = dist
                changes["served"] = dist.name
            self.data.update(changes)
            self.version += 1
            self.cond.notify_all()

    def snapshot(self):
        with self.cond:
            return self.version, json.dumps(self.data), self.dist

    def wait_change(self, seen, timeout):
        with self.cond:
            self.cond.wait_for(lambda: self.version != seen, timeout)
            return self.version, json.dumps(self.data)


def git(repo, *args):
    return subprocess.run(
        ["git", "-C", str(repo), *args], capture_output=True, text=True, check=True
    ).stdout.strip()


def build(args, state, rev):
    commits = git(args.repo, "log", "--format=%h  %ad  %s", "--date=format:%d/%m %H:%M", "-n", "15", rev)
    state.update(status="building", rev=rev[:7], message="", log="", commits=commits.splitlines())

    if (args.live / ".git").exists():
        git(args.live, "checkout", "--quiet", "--detach", "--force", rev)
    else:
        git(args.repo, "worktree", "add", "--quiet", "--detach", str(args.live), rev)

    if not (args.live / "web" / "build.sh").exists():
        state.update(
            status="waiting",
            message="La version web n'est pas encore dans master. La page affichera le jeu toute seule dès qu'elle y sera.",
        )
        return

    out = args.builds / rev[:12]
    shutil.rmtree(out, ignore_errors=True)
    log_path = args.builds / "last-build.log"
    started = time.monotonic()
    with open(log_path, "w", encoding="utf-8", errors="replace") as log:
        code = subprocess.run(
            [args.bash, "web/build.sh", out.as_posix()], cwd=args.live, stdout=log, stderr=subprocess.STDOUT
        ).returncode
    if code != 0 or not (out / "index.html").exists():
        tail = log_path.read_text(encoding="utf-8", errors="replace")[-6000:]
        state.update(
            status="failed",
            message=f"Le build a échoué (code {code}) ; la dernière version qui marchait reste servie.",
            log=tail,
        )
        return

    previous = state.dist
    state.update(dist=out, status="ok", message=f"Construit en {time.monotonic() - started:.0f} s.")
    if previous is not None and previous != out:
        shutil.rmtree(previous, ignore_errors=True)


def watch(args, state):
    built = None
    while True:
        try:
            rev = git(args.repo, "rev-parse", args.ref)
            if rev != built:
                built = rev  # set first: a failing build is retried on the next commit, not in a loop
                build(args, state, rev)
        except (OSError, subprocess.CalledProcessError) as err:
            detail = getattr(err, "stderr", "") or ""
            state.update(status="failed", message=f"{err}", log=detail[-6000:])
        time.sleep(args.interval)


def byte_range(header, size):
    """The (first, last) bytes a single `Range: bytes=...` asks for, or None to send the whole
    file (no header, another unit, several ranges). Raises ValueError when no byte of the file
    is in the range."""
    unit, _, spec = (header or "").partition("=")
    if unit.strip() != "bytes" or "," in spec:
        return None
    first, sep, last = spec.strip().partition("-")
    if not sep or not (first or last):
        return None
    try:
        if first:
            first = int(first)
            last = min(int(last), size - 1) if last else size - 1
        else:  # the last N bytes
            first, last = max(size - int(last), 0), size - 1
    except ValueError:
        return None
    if first < 0 or first > last:
        raise ValueError(header)
    return first, last


def make_handler(args, state):
    class Handler(BaseHTTPRequestHandler):
        server_version = "impacto-live"

        def log_message(self, format, *args):  # noqa: A002 (name imposed by the base class)
            pass

        def do_GET(self):
            path = urllib.parse.unquote(urllib.parse.urlsplit(self.path).path)
            if path == "/__events":
                return self.events()
            if path == "/__live.js":
                return self.send_bytes(LIVE_JS, MIME[".js"])
            if path == "/__status":
                return self.send_bytes(STATUS_PAGE, MIME[".html"])
            if path.startswith("/pack/"):
                return self.send_file(args.pack, path[len("/pack/"):], immutable=True, gzip_copy=True)
            # The game's icon, which tools/extract-icon.py puts in the pack: never in a build.
            if path == "/favicon.ico":
                return self.send_file(args.pack, "favicon.ico")
            _, _, dist = state.snapshot()
            if dist is None:
                return self.send_bytes(STATUS_PAGE, MIME[".html"])
            return self.send_file(dist, path.lstrip("/") or "index.html")

        def events(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            seen = -1
            try:
                while True:
                    version, data = state.wait_change(seen, 20)
                    chunk = f"data: {data}\n\n" if version != seen else ": ping\n\n"
                    seen = version
                    self.wfile.write(chunk.encode())
                    self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                pass

        def common_headers(self, mime, length, immutable, gzip=False, ranges=False):
            self.send_header("Content-Type", mime)
            if ranges:
                self.send_header("Accept-Ranges", "bytes")
            if gzip:
                self.send_header("Content-Encoding", "gzip")
                self.send_header("Vary", "Accept-Encoding")
            self.send_header("Content-Length", str(length))
            self.send_header("Cache-Control", "public, max-age=31536000, immutable" if immutable else "no-store")
            # Lets the page use SharedArrayBuffer and workers freely; every resource is same-origin.
            self.send_header("Cross-Origin-Opener-Policy", "same-origin")
            self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
            self.end_headers()

        def send_bytes(self, body, mime):
            self.send_response(200)
            self.common_headers(mime, len(body), immutable=False)
            self.wfile.write(body)

        def send_file(self, root, rel, immutable=False, gzip_copy=False):
            if root is None:
                return self.send_error(404, "no pack configured (--pack)")
            root = root.resolve()
            target = (root / rel).resolve()
            if not target.is_relative_to(root) or not target.is_file():
                return self.send_error(404)
            mime = MIME.get(target.suffix.lower()) or mimetypes.guess_type(target.name)[0] or "application/octet-stream"
            if target.suffix.lower() == ".html":
                body = target.read_bytes()
                body = body.replace(b"</body>", LIVE_TAG + b"</body>", 1) if b"</body>" in body else body + LIVE_TAG
                return self.send_bytes(body, mime)
            # The pack tool writes a gzip copy of the files that compress well; the browser
            # decodes it on the fly.
            packed = target.with_name(target.name + ".gz")
            gzip = gzip_copy and "gzip" in self.headers.get("Accept-Encoding", "") and packed.is_file()
            source = packed if gzip else target
            size = source.stat().st_size
            # Ranges let a <video> start anywhere and stream (the movies); a gzip copy is sent
            # whole, its ranges would not be the entry's.
            try:
                span = None if gzip else byte_range(self.headers.get("Range"), size)
            except ValueError:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            first, last = span or (0, size - 1)
            if span:
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {first}-{last}/{size}")
            else:
                self.send_response(200)
            self.common_headers(mime, last - first + 1, immutable, gzip, ranges=not gzip)
            with open(source, "rb") as f:
                f.seek(first)
                left = last - first + 1
                try:
                    while left > 0:
                        chunk = f.read(min(left, 1 << 20))
                        if not chunk:
                            break
                        self.wfile.write(chunk)
                        left -= len(chunk)
                except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
                    pass  # a <video> drops the requests it no longer needs while seeking

    return Handler


def main():
    here = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", type=Path, default=here, help="dépôt à suivre")
    parser.add_argument("--ref", default="master", help="branche ou ref à suivre")
    parser.add_argument("--live", type=Path, default=here.parent / "impacto-wt" / "live", help="worktree de build")
    parser.add_argument("--builds", type=Path, default=here.parent / "impacto-wt" / "web-builds")
    parser.add_argument("--pack", type=Path, help="paquet web du jeu, servi sous /pack/")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8410)
    parser.add_argument("--interval", type=float, default=3.0, help="secondes entre deux regards sur la ref")
    parser.add_argument("--bash", default=shutil.which("bash") or r"C:\Program Files\Git\bin\bash.exe")
    args = parser.parse_args()
    args.builds.mkdir(parents=True, exist_ok=True)

    state = State()
    threading.Thread(target=watch, args=(args, state), daemon=True).start()
    server = ThreadingHTTPServer((args.host, args.port), make_handler(args, state))
    server.daemon_threads = True
    print(f"impacto-rs en direct sur http://{args.host}:{args.port}/ (suit {args.ref})", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
