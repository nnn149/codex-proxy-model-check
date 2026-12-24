from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parent.parent / "frontend"
MOCK = Path(__file__).with_name("mock.js")

class Preview(SimpleHTTPRequestHandler):
    def do_GET(self):
        path = urlsplit(self.path).path
        if path in ("/", "/index.html"):
            html = (ROOT / "index.html").read_text().replace(
                '<script src="./app.js" defer></script>',
                '<script src="./mock.js"></script><script src="./app.js" defer></script>',
            )
            self.serve(html.encode(), "text/html; charset=utf-8")
        elif path == "/mock.js":
            self.serve(MOCK.read_bytes(), "text/javascript")
        elif path in ("/app.js", "/app.css", "/full-preview.js"):
            self.serve((ROOT / path[1:]).read_bytes(), "text/javascript" if path.endswith("js") else "text/css")
        else:
            self.send_error(404)

    def serve(self, body, content_type):
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

if __name__ == "__main__":
    ThreadingHTTPServer(("127.0.0.1", 8876), Preview).serve_forever()
