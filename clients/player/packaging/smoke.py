"""Run only with an isolated test HOME and a disposable Pyxis core."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

APP = 'io.github.simonwjackson.Pyxis'
HOME = Path.home()
if HOME.name != 'player-pack-home' or not os.environ['FLATPAK_USER_DIR'].startswith(str(HOME) + '/'):
    raise SystemExit('Use the isolated player-pack-home user installation')


def run(*args):
    subprocess.run(args, check=True, timeout=90)


run('flatpak', '--user', 'install', '--noninteractive', '--reinstall', '--bundle', sys.argv[1])
run('flatpak', '--user', 'info', '--show-permissions', APP)
root = HOME / '.var/app' / APP
config = root / 'config/pyxis-player/device.json'
config.parent.mkdir(parents=True, exist_ok=True)
config.write_text(json.dumps({'address': 'http://127.0.0.1:4591'}))
log = root / '.local/state/pyxis-player/player.log'
socket = f'pyxis-test-{os.getpid()}'
wayland = Path(os.environ['XDG_RUNTIME_DIR']) / socket
with subprocess.Popen(['weston', '--backend=headless', '--renderer=pixman', '--no-config',
                       '--socket=' + socket, '--idle-time=0']) as compositor:
    try:
        for _ in range(100):
            if wayland.exists():
                break
            time.sleep(.1)
        assert wayland.exists(), 'Weston socket missing'
        os.environ['WAYLAND_DISPLAY'] = socket
        if log.exists():
            log.unlink()
        with tempfile.TemporaryFile() as instance, subprocess.Popen([
            'flatpak', '--user', 'run', '--die-with-parent',
            '--instance-id-fd=' + str(instance.fileno()), '--env=SLINT_BACKEND=winit-software',
            '--env=XDG_STATE_HOME=' + str(root / '.local/state'), APP,
        ], pass_fds=(instance.fileno(),)) as player:
            try:
                for _ in range(200):
                    assert player.poll() is None, 'player exited early'
                    if log.exists():
                        current = log.read_text()
                        loaded = any('library.albums.query' in line and 'status=200' in line
                                     for line in current.splitlines())
                        if 'realtime device registered' in current and loaded:
                            print('Started, loaded the library and registered realtime on 4591')
                            break
                    time.sleep(.1)
                else:
                    raise SystemExit('No library and realtime confirmation')
            finally:
                instance.seek(0)
                number = instance.read().strip().decode()
                if number.isdigit():
                    subprocess.run(['flatpak', 'kill', number], timeout=5, check=True)
                if player.poll() is None:
                    player.terminate()
    finally:
        compositor.terminate()
