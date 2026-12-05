"""One loopback HTTP fixture per trial; a bound, non-listening port refuses connections."""
import socket
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit


class FixtureServer:
    def __init__(self, cases):
        self.responses = {case["id"]: case.get("http") for case in cases}
        self.requests = []

    def __enter__(self):
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                fixture.requests.append(self.path)
                parts = urlsplit(self.path).path.split("/")
                response = fixture.responses.get(unquote(parts[2])) if len(parts) > 2 and parts[1] == "case" else None
                status, body = (404, "unknown case") if response is None else (int(response["status"]), response["body"])
                body = body.encode("utf-8")
                self.send_response(status)
                if status == 204:  # RFC 9110: no content, so no body and no Content-Length
                    self.end_headers()
                    return
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.refused = socket.socket()
        self.refused.bind(("127.0.0.1", 0))
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        return self

    def url(self, case):
        port = self.refused.getsockname()[1] if case.get("http") is None else self.server.server_port
        return f"http://127.0.0.1:{port}/case/{case['id']}/latest?base=EUR&symbols=USD"

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)
        self.refused.close()
