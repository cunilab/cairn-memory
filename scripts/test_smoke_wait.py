import os
import subprocess
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

from smoke_wait import wait_for_health


class SmokeWaitTest(unittest.TestCase):
    def server(self, health):
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append(self.path)
                if (status := health(len(requests))) is not None:
                    self.send_response_only(status)
                    self.end_headers()

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_port}/cairn-memory/health", requests

    def test_late_ready(self):
        url, requests = self.server(lambda n: 200 if n == 4 else 503)
        wait_for_health(url, os.getpid(), timeout=5)
        self.assertEqual(requests, ["/cairn-memory/health"] * 4)

    def test_never_ready_and_request_times_out(self):
        release = threading.Event()

        def stall(_):
            release.wait()

        url, requests = self.server(stall)
        self.addCleanup(release.set)
        with self.assertRaisesRegex(RuntimeError, "did not become ready"):
            wait_for_health(url, os.getpid(), timeout=2)
        self.assertGreaterEqual(len(requests), 2)

    def test_exited_process_is_detected_before_any_probe(self):
        url, requests = self.server(lambda _: 200)
        with subprocess.Popen([sys.executable, "-c", "pass"]) as process:
            process.wait()
            with self.assertRaisesRegex(RuntimeError, "server exited"):
                wait_for_health(url, process.pid, timeout=5)
        self.assertEqual(requests, [])


if __name__ == "__main__":
    unittest.main()
