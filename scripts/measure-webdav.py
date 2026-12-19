"""Run on a private GTK display with GVfs. Count requests including mount setup."""
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import argparse
import os
import subprocess
import threading
import time


def resource(path, kind):
    return (f'<D:response><D:href>{path}</D:href><D:propstat><D:prop>'
            f'<D:resourcetype>{kind}</D:resourcetype>'
            '<D:getcontentlength>4096</D:getcontentlength>'
            '<D:getcontenttype>text/plain</D:getcontenttype>'
            '<D:getlastmodified>Fri, 01 Dec 2023 00:00:00 GMT</D:getlastmodified>'
            '</D:prop><D:status>HTTP/1.1 200 OK</D:status>'
            '</D:propstat></D:response>').encode()


class Share(BaseHTTPRequestHandler):
    def log_request(self, *args):
        self.server.requests[self.command] += 1

    def do_OPTIONS(self):
        time.sleep(.010)
        self.send_response(200)
        self.send_header("DAV", "1")
        self.send_header("Allow", "OPTIONS, PROPFIND")
        self.end_headers()

    def do_PROPFIND(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        time.sleep(.010)
        self.send_response(207)
        self.send_header("Content-Type", "application/xml")
        self.end_headers()
        self.wfile.write(b'<D:multistatus xmlns:D="DAV:">')
        if self.path == "/":
            self.wfile.write(resource("/", "<D:collection/>"))
            if self.headers.get("Depth") == "1":
                self.wfile.write(self.server.children)
        else:
            self.wfile.write(resource(self.path, ""))
        self.wfile.write(b"</D:multistatus>")


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--search", action="store_true", help="measure zero, sparse and broad remote filename searches")
test = "search::walk::delayed_remote" if parser.parse_args().search else "network::tests::delayed_listing"

for count in (1_000, 100_000):
    with ThreadingHTTPServer(("127.0.0.1", 0), Share) as server:
        server.requests = Counter()
        server.children = b"".join(resource(f"/entry-{n:06}.txt", "") for n in range(count))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            subprocess.run(["dbus-run-session", "--", "cargo", "test", "--release",
                            "--locked", "--bin", "odyssey", "--", "--ignored", "--exact",
                            test, "--nocapture"], check=True,
                           env=dict(os.environ, ODYSSEY_MEASURE_DAV_PORT=str(server.server_port),
                                    ODYSSEY_MEASURE_COUNT=str(count)))
        finally:
            server.shutdown()
        print(f"entries={count} requests={dict(server.requests)}", flush=True)
        assert server.requests["PROPFIND"] and not server.requests["GET"]
