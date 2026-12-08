"""Serves a web build with its game pack, on this computer only.

    python web/serve.py --pack <pack-dir> [--site target/web] [--port 8080]

The site is served at /, the pack (made by `sg0-app pack`) at /pack/, the default pack
address of the page. Pack files answer byte ranges (206), which the movies stream in. Same headers as tools/live-server.py: cross-origin isolation, no caching
of the app, and long caching of the pack files, whose names change with their content
(except manifest.txt, revalidated every time). A pack file with a `.gz` copy beside it is
sent compressed to browsers that accept gzip.
"""

import argparse
import functools
import re
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Limited:
    """The first `left` bytes of a file, as `copyfile` reads it."""

    def __init__(self, f, left):
        self.f, self.left = f, left

    def read(self, n=-1):
        n = self.left if n < 0 else min(n, self.left)
        data = self.f.read(n)
        self.left -= len(data)
        return data

    def close(self):
        self.f.close()


class Handler(SimpleHTTPRequestHandler):
    pack = None

    def send_range(self, header):
        target = Path(self.translate_path(self.path))
        if not target.is_file():
            return super().send_head()
        size = target.stat().st_size
        match = re.fullmatch(r"bytes=(\d*)-(\d*)", header.strip())
        if match is None or match[1] == match[2] == "":
            return super().send_head()
        if match[1] == "":
            start, end = max(0, size - int(match[2])), size - 1
        else:
            start = int(match[1])
            end = min(size - 1, int(match[2])) if match[2] else size - 1
        if start >= size or start > end:
            self.send_response(416)
            self.send_header("Content-Range", f"bytes */{size}")
            self.send_header("Content-Length", "0")
            self.end_headers()
            return None
        f = open(target, "rb")
        f.seek(start)
        self.send_response(206)
        self.send_header("Content-Type", self.guess_type(str(target)))
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.end_headers()
        return Limited(f, end - start + 1)

    def send_head(self):
        path = self.path.split("?", 1)[0]
        ranged = self.headers.get("Range")
        if self.pack is not None and path.startswith("/pack/") and ranged:
            return self.send_range(ranged)
        accepts_gzip = "gzip" in self.headers.get("Accept-Encoding", "")
        if self.pack is None or not path.startswith("/pack/") or not accepts_gzip:
            return super().send_head()
        target = Path(self.translate_path(self.path))
        packed = target.with_name(target.name + ".gz")
        if not target.is_file() or not packed.is_file():
            return super().send_head()
        f = open(packed, "rb")
        self.send_response(200)
        self.send_header("Content-Type", self.guess_type(str(target)))
        self.send_header("Content-Encoding", "gzip")
        self.send_header("Vary", "Accept-Encoding")
        self.send_header("Content-Length", str(packed.stat().st_size))
        self.end_headers()
        return f

    def translate_path(self, path):
        if self.pack is not None and path.startswith("/pack/"):
            # The base class resolves the path safely inside self.directory.
            site, self.directory = self.directory, str(self.pack)
            try:
                return super().translate_path(path[len("/pack"):])
            finally:
                self.directory = site
        return super().translate_path(path)

    def copyfile(self, source, outputfile):
        try:
            super().copyfile(source, outputfile)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError):
            # A <video> element cancels range requests while seeking.
            pass

    def end_headers(self):
        path = self.path.split("?", 1)[0]
        if path.startswith("/pack/") and not path.endswith("/manifest.txt"):
            self.send_header("Cache-Control", "public, max-age=31536000, immutable")
            if not self.headers.get("Range"):
                self.send_header("Accept-Ranges", "bytes")
        else:
            self.send_header("Cache-Control", "no-cache")
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        super().end_headers()


def main():
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--site", type=Path, default=root / "target" / "web")
    parser.add_argument("--pack", type=Path, help="web pack, served at /pack/")
    parser.add_argument("--port", type=int, default=8080)
    args = parser.parse_args()
    Handler.pack = args.pack.resolve() if args.pack else None
    Handler.extensions_map = {
        **Handler.extensions_map,
        ".wasm": "application/wasm",
        ".js": "text/javascript",
        ".mp4": "video/mp4",
    }
    handler = functools.partial(Handler, directory=str(args.site.resolve()))
    server = ThreadingHTTPServer(("127.0.0.1", args.port), handler)
    print(f"http://127.0.0.1:{args.port}/", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
