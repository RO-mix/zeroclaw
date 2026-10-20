#!/usr/bin/env python3
"""wake_father — триггер будения father-пейна в herdr.

Задача планировщика (пользователь Homework, каждую минуту):
для каждой заявки в inbox без ответа в outbox — herdr agent prompt father.
Не исполняет заявки сам: лимиты, отчёты, вопросы — контракт father'а
(tools/father-bridge/BOOTSTRAP.md, SPEC.md).
"""
import json
import subprocess
import sys
from datetime import date
from pathlib import Path

HERDR = r"C:\Users\Homework\AppData\Local\Programs\Herdr\bin\herdr.exe"
BRIDGE = Path(r"C:\Users\Homework\.zeroclaw\agents\demiurge\workspace\BRIDGE")
INBOX, OUTBOX = BRIDGE / "inbox", BRIDGE / "outbox"
DAILY_LIMIT = 10
COUNTER = BRIDGE / ".daily-counter.json"
LOG = BRIDGE / "wake.log"


def log(msg: str) -> None:
    with LOG.open("a", encoding="utf-8") as f:
        f.write(f"{date.today().isoformat()} {msg}\n")


def daily_count() -> int:
    try:
        data = json.loads(COUNTER.read_text(encoding="utf-8"))
        if data.get("date") == date.today().isoformat():
            return int(data.get("n", 0))
    except Exception:
        pass
    return 0


def bump_counter() -> None:
    COUNTER.write_text(
        json.dumps({"date": date.today().isoformat(), "n": daily_count() + 1}),
        encoding="utf-8",
    )


def refuse(req: Path, reason: str) -> None:
    out = OUTBOX / f"{req.stem}.json"
    out.write_text(
        json.dumps(
            {"request_id": req.stem, "status": "refused", "reason": reason},
            ensure_ascii=False,
            indent=1,
        ),
        encoding="utf-8",
    )
    log(f"refused {req.stem}: {reason}")


def father_idle() -> bool:
    r = subprocess.run(
        [HERDR, "agent", "get", "father"],
        capture_output=True, text=True, timeout=30,
    )
    if r.returncode != 0:
        return False
    try:
        out = json.loads(r.stdout)
        agent = out.get("result", {}).get("agent", {})
        return agent.get("agent_status") == "idle" and agent.get("interactive_ready", False)
    except Exception:
        return False


def main() -> int:
    if not INBOX.is_dir():
        return 0
    pending = []
    for req in sorted(INBOX.glob("*.json")):
        if req.name.startswith("."):
            continue
        if (OUTBOX / req.name).exists() or (OUTBOX / f"{req.stem}.question.json").exists() \
                or (OUTBOX / f"{req.stem}.approval.json").exists():
            continue  # уже обработана или ожидает ответа Демиурга
        pending.append(req)
    if not pending:
        return 0
    if not father_idle():
        log("father busy, skip cycle")
        return 0
    for req in pending:
        if daily_count() >= DAILY_LIMIT:
            refuse(req, "daily_limit")
            continue
        try:
            payload = json.loads(req.read_text(encoding="utf-8"))
            rid = payload.get("id", req.stem)
            rtype = payload.get("type", "?")
        except Exception:
            refuse(req, "bad_json")
            continue
        wake = (
            f"НОВАЯ ЗАЯВКА {rid} (type={rtype}). "
            f"Прочитай BRIDGE/inbox/{req.name} и действуй по BOOTSTRAP."
        )
        r = subprocess.run(
            [HERDR, "agent", "prompt", "father", wake],
            capture_output=True, text=True, timeout=60,
        )
        if r.returncode == 0:
            bump_counter()
            log(f"waked {rid} ({rtype})")
        else:
            log(f"wake_failed {rid}: {r.stderr.strip()[:200]}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
