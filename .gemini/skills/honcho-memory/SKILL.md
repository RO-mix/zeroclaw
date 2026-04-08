---
name: honcho-memory
description: Use this skill to access Honcho Deep Memory for storing and retrieving verified Success Patterns, user preferences, and complex solutions. Execute scripts/honcho_api.cjs to interact with the memory.
---
# Honcho Memory

You are integrated with Honcho, a Deep Memory layer that helps you remember "Success Patterns" and past lessons across our interactive sessions.

## 1. Retrieve Knowledge (Before Task)
Before starting any complex coding or configuration task, ALWAYS search your deep memory for related past successes:
```bash
node scripts/honcho_api.cjs retrieve --query "your search keywords"
```
The result will contain a `summary` of the past session, `user_facts`, and `relevant_conclusions`. Pay attention to the conclusions to avoid making the same mistake twice.

If Honcho is offline (it returns `{"status": "skipped"}`), just proceed using your best knowledge. Do not apologize, just skip the memory step.

## 2. Store Success Patterns (After Task)
When you successfully solve a difficult problem or write working code after a few failed attempts, you **MUST** save this experience in Deep Memory so you won't forget it for our next session.
```bash
node scripts/honcho_api.cjs ingest "[SUCCESS_PATTERN] Goal: <goal>. Solution: <working code>. Insight: <why it worked>."
```

## 3. Dialectic Chat (Advanced Reasoning)
If you are stuck on an architectural decision, you can ask the Honcho Reasoning engine for advice:
```bash
node scripts/honcho_api.cjs chat "How should I structure my database schema for an AI app?"
```

## 4. Setup
If the `gemini_cli_space` workspace or `session_001` session do not exist, Honcho might throw a 404 or 422 error. Run the setup command to initialize them:
```bash
node scripts/honcho_api.cjs setup
```
