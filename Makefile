# Makefile для управления ZeroClaw в Docker

# Переменные
COMPOSE_FILE = docker-compose.prod.yml
CONTAINER_NAME = zeroclaw-daemon
DOCKER_EXEC = docker exec -it $(CONTAINER_NAME) zeroclaw

.PHONY: help build build-zeroclaw up down restart rebuild-up rebuild-up-nocache status logs shell onboard agent paircode doctor \
        gateway daemon acp service estop cron models providers channel integrations \
        skills migrate auth hardware peripheral memory config update self-test completions clean

help: ## Показать это справочное сообщение
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) | sort | awk 'BEGIN {FS = ":.*?## "}; {printf "\033[36m%-20s\033[0m %s\n", $$1, $$2}'

# --- Управление контейнером ---

build: ## Пересобрать Docker образ
	docker-compose -f $(COMPOSE_FILE) build

up: ## Запустить контейнер в фоновом режиме
	docker-compose -f $(COMPOSE_FILE) up -d

down: ## Остановить и удалить контейнер
	docker-compose -f $(COMPOSE_FILE) down

restart: ## Перезапустить контейнер
	docker-compose -f $(COMPOSE_FILE) restart

# Явная пересборка образа zeroclaw, затем подъём стека (см. docs/ops/MAKE_USAGE.md)
rebuild-up: down build-zeroclaw up ## Остановить стек, собрать только zeroclaw, запустить up -d

rebuild-up-nocache: down ## То же, что rebuild-up, но build --no-cache для zeroclaw
	docker-compose -f $(COMPOSE_FILE) build --no-cache zeroclaw
	docker-compose -f $(COMPOSE_FILE) up -d

build-zeroclaw: ## Собрать только сервис zeroclaw (без grafeo/qdrant)
	docker-compose -f $(COMPOSE_FILE) build zeroclaw

logs: ## Показать логи (Ctrl+C для выхода)
	docker-compose -f $(COMPOSE_FILE) logs -f $(CONTAINER_NAME)

shell: ## Войти в консоль (bash) внутри контейнера
	docker exec -it $(CONTAINER_NAME) bash

# --- Команды ZeroClaw ---

onboard: ## Инициализация воркспейса и конфигурации (интерактивно)
	$(DOCKER_EXEC) onboard

agent: ## Запуск интерактивного цикла AI агента
	$(DOCKER_EXEC) agent

gateway: ## Управление gateway сервером (webhooks, websockets)
	$(DOCKER_EXEC) gateway help

paircode: ## Получить код сопряжения для веб-панели
	$(DOCKER_EXEC) gateway get-paircode

daemon: ## Запуск демона (gateway + channels + heartbeat + scheduler)
	$(DOCKER_EXEC) daemon

acp: ## Запуск ACP (Agent Control Protocol) сервера
	$(DOCKER_EXEC) acp

service: ## Управление жизненным циклом системного сервиса
	$(DOCKER_EXEC) service help

doctor: ## Диагностика системы (свежесть демона/каналов)
	$(DOCKER_EXEC) doctor

status: ## Показать полный статус системы
	$(DOCKER_EXEC) status

estop: ## Управление состоянием экстренной остановки
	$(DOCKER_EXEC) estop help

cron: ## Управление запланированными задачами
	$(DOCKER_EXEC) cron help

models: ## Управление каталогами моделей провайдеров
	$(DOCKER_EXEC) models help

providers: ## Список поддерживаемых AI провайдеров
	$(DOCKER_EXEC) providers

channel: ## Управление каналами (Telegram, Discord, Slack)
	$(DOCKER_EXEC) channel help

integrations: ## Просмотр доступных интеграций (50+)
	$(DOCKER_EXEC) integrations

skills: ## Управление навыками (capabilities)
	$(DOCKER_EXEC) skills help

migrate: ## Миграция данных из других систем
	$(DOCKER_EXEC) migrate help

auth: ## Управление профилями аутентификации провайдеров
	$(DOCKER_EXEC) auth help

hardware: ## Поиск и инспекция USB оборудования
	$(DOCKER_EXEC) hardware

peripheral: ## Управление периферией (STM32, RPi GPIO и т.д.)
	$(DOCKER_EXEC) peripheral help

memory: ## Управление памятью агента (list, get, stats, clear)
	$(DOCKER_EXEC) memory help

config: ## Управление конфигурацией
	$(DOCKER_EXEC) config help

update: ## Умное обновление ZeroClaw (только при наличии изменений)
	@echo "Checking for remote updates..."
	@git fetch origin
	@LOCAL=$$(git rev-parse HEAD); \
	REMOTE=$$(git rev-parse @{u}); \
	if [ "$$LOCAL" = "$$REMOTE" ]; then \
		echo "ZeroClaw is already up to date (version: $$LOCAL)."; \
	else \
		echo "New updates found! Pulling changes..."; \
		git pull --autostash --rebase; \
		echo "Rebuilding Docker image..."; \
		$(MAKE) build; \
		$(MAKE) up; \
		echo "Update complete! ZeroClaw is now at version $$(git rev-parse --short HEAD)."; \
	fi

self-test: ## Запуск диагностических тестов
	$(DOCKER_EXEC) self-test

completions: ## Сгенерировать скрипт автодополнения для shell
	$(DOCKER_EXEC) completions bash

# --- Дополнительно ---

clean: ## Удалить контейнер и вольюмы (ОСТОРОЖНО: удаляет данные!)
	docker-compose -f $(COMPOSE_FILE) down -v
	@echo "Volumes and containers removed."
