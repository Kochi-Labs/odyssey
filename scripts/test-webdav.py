"""Read-only WebDAV fixture for the HTTPS loopback test."""
import base64
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
import ssl
import sys

auth = base64.b64encode(b"reader:" + os.environb[b"ODYSSEY_PASSWORD"]).decode()


def resource(path, kind):
    return f"""<D:response><D:href>{path}</D:href><D:propstat>
        <D:prop><D:resourcetype>{kind}</D:resourcetype></D:prop>
        <D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"""


class Share(BaseHTTPRequestHandler):
    def authenticated(self):
        if self.headers.get("Authorization") == f"Basic {auth}":
            return True
        self.send_response(401)
        self.send_header("WWW-Authenticate", 'Basic realm="share"')
        self.end_headers()
        return False

    def do_OPTIONS(self):
        if self.authenticated():
            self.send_response(200)
            self.send_header("DAV", "1")
            self.send_header("Allow", "OPTIONS, PROPFIND")
            self.end_headers()

    def do_PROPFIND(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if not self.authenticated():
            return
        path = self.path.rstrip("/")
        if path == "/denied":
            self.send_error(403)
            return
        if path not in ("", "/large"):
            self.send_error(404)
            return
        self.send_response(207)
        self.send_header("Content-Type", "application/xml")
        self.end_headers()
        self.wfile.write(b'<D:multistatus xmlns:D="DAV:">')
        self.wfile.write(resource(path + "/", "<D:collection/>").encode())
        if self.headers.get("Depth") == "1":
            if path == "/large":
                # Cut the authenticated collection response short.
                os._exit(0)
            self.wfile.write(resource("/Quarter%20Notes.txt", "").encode())
            for folder in ("/large/", "/denied/"):
                self.wfile.write(resource(folder, "<D:collection/>").encode())
        self.wfile.write(b"</D:multistatus>")


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain("cert", "key")
with ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Share) as server:
    server.socket = context.wrap_socket(server.socket, server_side=True)
    server.serve_forever()
