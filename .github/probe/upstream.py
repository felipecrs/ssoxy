# Temporary probe (removed before merge): a fake upstream. /login sets an HttpOnly session cookie and
# a persistent one; anything else echoes the Cookie header it received.
import http.server


class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        if self.path.startswith('/login'):
            self.send_header('Set-Cookie', 'sid=sid-7c1f0e; Path=/; HttpOnly')
            self.send_header('Set-Cookie', 'keep=keep-91ad4b; Path=/; Max-Age=3600')
            body = b'logged in'
        else:
            self.send_header('Content-Type', 'application/json')
            body = ('{"cookie":"%s"}' % self.headers.get('Cookie', '')).encode()
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


http.server.ThreadingHTTPServer(('127.0.0.1', 8765), H).serve_forever()
