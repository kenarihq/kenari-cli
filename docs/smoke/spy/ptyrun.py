"""Run a program on a pseudo-terminal and type answers when a prompt appears (smoke helper)."""
import os, pty, time, select, re, fcntl, termios, struct
ANSI = re.compile(r'\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07]*\x07')
def run(argv, env, steps, cwd=None, timeout=90):
    """steps: list of (regex to wait for in output since the last step, text to send)."""
    pid, fd = pty.fork()
    if pid == 0:
        if cwd: os.chdir(cwd)
        os.execvpe(argv[0], argv, env)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 140, 0, 0))
    allout = ""
    cursor = 0
    i = 0
    deadline = time.time() + timeout
    status = None
    while time.time() < deadline:
        r, _, _ = select.select([fd], [], [], 0.2)
        if r:
            try:
                data = os.read(fd, 65536)
            except OSError:
                data = b""
            if data:
                allout += ANSI.sub('', data.decode('utf8', 'replace'))
        if i < len(steps) and re.search(steps[i][0], allout[cursor:]):
            time.sleep(0.3)
            os.write(fd, steps[i][1].encode())
            cursor = len(allout)
            i += 1
        done, st = os.waitpid(pid, os.WNOHANG)
        if done:
            status = st
            while True:
                r, _, _ = select.select([fd], [], [], 0.2)
                if not r: break
                try: d = os.read(fd, 65536)
                except OSError: break
                if not d: break
                allout += ANSI.sub('', d.decode('utf8', 'replace'))
            break
    else:
        os.kill(pid, 9)
    return allout, status, i
