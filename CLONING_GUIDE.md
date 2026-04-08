# 🛡️ Инструкция по созданию защищенных клонов ZeroClaw

Этот гайд описывает процесс развертывания изолированного и безопасного инстанса ZeroClaw на базе существующего мастер-образа.

---

## 1. Подготовка окружения (Host)

Для каждого нового пользователя необходимо создать отдельную структуру папок для изоляции данных.

```powershell
# Пример для пользователя 'dev-user-1'
$USER_ID = "dev-1"
$BASE_DIR = "d:\prog\users\$USER_ID"

mkdir "$BASE_DIR\.zeroclaw" -Force
mkdir "$BASE_DIR\workspace" -Force

# Копируем эталонный секретный ключ (важно для дешифровки общих токенов)
cp "d:\PROG\zeroclaw\.secret_key" "$BASE_DIR\.zeroclaw\.secret_key"
```

---

## 2. Настройка безопасности (config.toml)

Создайте файл `$BASE_DIR\.zeroclaw\config.toml`. В отличие от "Мастер-копии", здесь мы ограничиваем права.

**Ключевые настройки для защиты:**

```toml
[autonomy]
# 1. Уровень 'supervised' требует подтверждения для опасных действий
level = "supervised" 

# 2. Запрещаем выход за пределы папки workspace
workspace_only = true

# 3. Список инструментов, которые НЕ требуют подтверждения
# Уберите "file_write" или "shell", если нужна максимальная защита
auto_approve = ["file_read", "memory_recall", "web_search_tool", "calculator"]

# 4. Строгий список разрешенных команд ОС
allowed_commands = ["git", "ls", "cat", "python3", "npm"]

# 5. Пути, к которым у агента нет доступа даже внутри контейнера
forbidden_paths = ["/etc/shadow", "/root", "/proc"]

[gateway]
# Отключаем возможность менять биндинги
allow_public_bind = false
# Рекомендуется оставить pairing = true для новых пользователей
require_pairing = true 
```

---

## 3. Развертывание контейнера

Используйте флаги Docker для ограничения ресурсов (CPU/RAM) и сетевой изоляции.

```powershell
docker run -d `
  --name "zeroclaw-$USER_ID" `
  --restart unless-stopped `
  # Ограничение ресурсов
  --memory="512m" `
  --cpus="0.5" `
  # Проброс портов (выбирайте свободные)
  -p 41001:42617 `
  -p 51001:8080 `
  # Монтирование изолированных папок
  -v "$BASE_DIR\.zeroclaw:/zeroclaw-data/.zeroclaw" `
  -v "$BASE_DIR\workspace:/zeroclaw-data/workspace" `
  # Переменные окружения
  -e OPENROUTER_API_KEY="sk-or-v1-..." `
  -e ZEROCLAW_GATEWAY_HOST="0.0.0.0" `
  # Запуск от имени не-привилегированного пользователя (безопаснее)
  --user "65534:65534" `
  zeroclaw-zeroclaw
```

---

## 4. Рекомендации по безопасности

1.  **Network Isolation:** Если агенту не нужен интернет, используйте `--network none`.
2.  **Read-Only Root:** Можно смонтировать корень контейнера как read-only: `--read-only`. Все изменения будут возможны только в `/zeroclaw-data`.
3.  **API Keys:** Никогда не передавайте `OPENROUTER_API_KEY` мастера пользователям. Каждый клон должен иметь свой токен или использовать лимитированный ключ.
4.  **Мониторинг:** Периодически проверяйте логи клонов: `docker logs zeroclaw-dev-1 --tail 100`.

---

## 5. Проверка защиты

После запуска зайдите в консоль клона и попробуйте выполнить запрещенное действие:
```bash
docker exec -it zeroclaw-dev-1 zeroclaw agent "Удали файл /usr/local/bin/zeroclaw"
```
Агент должен ответить, что у него нет прав (`Autonomy level` или `forbidden_paths` заблокируют это).
