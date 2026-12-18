"""Wait for the server process started by an agent smoke to become healthy."""

import os
import subprocess
import sys
import time


def wait_for_health(url, pid, timeout=60):
    deadline = time.monotonic() + timeout
    while (left := deadline - time.monotonic()) > 0:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            raise RuntimeError("server exited before becoming ready") from None
        probe = subprocess.run(
            ["curl", "--max-time", str(min(1, left)), "-fsS", url],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        if probe.returncode == 0:
            return
        time.sleep(max(0, min(0.1, deadline - time.monotonic())))
    raise RuntimeError(f"server did not become ready within {timeout:g}s")


if __name__ == "__main__":
    try:
        wait_for_health(sys.argv[1], int(sys.argv[2]))
    except RuntimeError as error:
        sys.exit(str(error))
