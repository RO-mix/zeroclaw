#!/usr/bin/env python3
"""watch_inbox.py — событийный триггер father-bridge (watchdog).

Висит на BRIDGE/inbox: при появлении *.json запускает wake_father.py
(лимиты, idle-guard, herdr agent prompt). Замена минутного опроса:
реакция ~мгновенная, CPU ноль. Запуск: задача планировщика zeroclaw-father-wake
(вход в систему, pythonw, Homework).
"""
import subprocess
import sys
import time
from pathlib import Path

BRIDGE = Path(r"C:\Users\Homework\.zeroclaw\agents\demiurge\workspace\BRIDGE")
INBOX = BRIDGE / "inbox"
WAKE = Path(r"D:\PROG\zeroclaw\tools\father-bridge\wake_father.py")
LOG = BRIDGE / "wake.log"


def log(msg: str) -> None:
    with LOG.open("a", encoding="utf-8") as f:
        f.write(f"{time.strftime('%Y-%m-%d %H:%M:%S')} {msg}\n")


def fire() -> None:
    subprocess.Popen(
        [r"C:\Python313\pythonw.exe", str(WAKE)],
        cwd=str(WAKE.parent),
        close_fds=True,
    )


def main() -> int:
    from watchdog.events import FileSystemEventHandler
    from watchdog.observers import Observer

    class Handler(FileSystemEventHandler):
        def on_created(self, event):
            if not event.is_directory and event.src_path.endswith(".json"):
                fire()

        def on_moved(self, event):
            dest = getattr(event, "dest_path", "")
            if not event.is_directory and str(dest).endswith(".json"):
                fire()

    observer = Observer()
    observer.schedule(Handler(), str(INBOX), recursive=False)
    observer.start()
    log("watcher-py started")
    try:
        while True:
            time.sleep(3600)
    except KeyboardInterrupt:
        observer.stop()
    observer.join()
    return 0


if __name__ == "__main__":
    sys.exit(main())
