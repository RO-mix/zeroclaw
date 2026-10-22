#!/usr/bin/env python3
"""watch_inbox.py — событийный триггер father-bridge (watchdog), полнодуплексный.

Висит на BRIDGE/inbox: при появлении *.json запускает wake_father.py
(лимиты, idle-guard, herdr agent prompt). Замена минутного опроса:
реакция ~мгновенная, CPU ноль. Запуск: задача планировщика zeroclaw-father-wake
(вход в систему, pythonw, Homework).

С 22.10 также следит за BRIDGE/outbox: новый ответ отца (*.json) будит
Демиурга (cron once) — раньше ответ ждал «следующего хода/патруля» (лаг до
утра), петля была полудуплексной.
"""
import subprocess
import sys
import time
from pathlib import Path

BRIDGE = Path(r"C:\Users\Homework\.zeroclaw\agents\demiurge\workspace\BRIDGE")
INBOX = BRIDGE / "inbox"
OUTBOX = BRIDGE / "outbox"
WAKE = Path(r"C:\Users\Homework\.zeroclaw\father-bridge\wake_father.py")
EXE = Path(r"C:\Users\Homework\.zeroclaw\zeroclaw.exe")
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


def wake_demirge(req_name: str) -> None:
    """Новый ответ отца в outbox — ход Демиурга: свести, верифицировать, доложить."""
    stem = req_name[:-5] if req_name.endswith(".json") else req_name
    prompt = (
        f"НОВЫЙ ОТВЕТ ОТЦА {stem}. Прочитай BRIDGE/outbox/{req_name} "
        f"(+ BRIDGE/outbox/{stem}.md). Сведи результат, верифицируй исполнение "
        f"своими инструментами (факты-артефакты), фиксация по регламенту "
        f"(DECISIONS/REPORTS), доклад Раму в тот же чат — по регламенту "
        f"«проактивность», не жди вопроса."
    )
    try:
        subprocess.Popen(
            [str(EXE), "cron", "once", "--agent", "demiurge", "--prompt", "5s", prompt],
            cwd=str(BRIDGE),
            close_fds=True,
        )
        log(f"waked demiurge for {stem}")
    except Exception as e:
        log(f"wake_demiurge_failed {stem}: {e}")


def main() -> int:
    from watchdog.events import FileSystemEventHandler
    from watchdog.observers import Observer

    class InboxHandler(FileSystemEventHandler):
        def on_created(self, event):
            if not event.is_directory and event.src_path.endswith(".json"):
                fire()

        def on_moved(self, event):
            dest = getattr(event, "dest_path", "")
            if not event.is_directory and str(dest).endswith(".json"):
                fire()

    class OutboxHandler(FileSystemEventHandler):
        def on_created(self, event):
            if not event.is_directory and event.src_path.endswith(".json"):
                wake_demirge(Path(event.src_path).name)

    observer = Observer()
    observer.schedule(InboxHandler(), str(INBOX), recursive=False)
    observer.schedule(OutboxHandler(), str(OUTBOX), recursive=False)
    observer.start()
    log("watcher-py started (duplex)")

    def pending() -> bool:
        for f in INBOX.glob("*.json"):
            if f.name.startswith("."):
                continue
            stem = f.stem
            if not ((BRIDGE / "outbox" / f"{stem}.json").exists()
                    or (BRIDGE / "outbox" / f"{stem}.question.json").exists()
                    or (BRIDGE / "outbox" / f"{stem}.approval.json").exists()):
                return True
        return False

    try:
        while True:
            time.sleep(60)
            # heartbeat: если событие ушло в skip (father был busy) — повторяем
            if pending():
                fire()
    except KeyboardInterrupt:
        observer.stop()
    observer.join()
    return 0


if __name__ == "__main__":
    sys.exit(main())
