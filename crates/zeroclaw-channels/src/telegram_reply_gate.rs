//! Reply-to-bot gate for the ratification intercept.
//!
//! Вынесено из `telegram.rs` намеренно (виза 01.12): конструкторы
//! `ChannelMessage` в телеграме получают однострочный вызов
//! `self.message_replies_to_bot(message)`, а вся логика живёт здесь —
//! так diff против апстрима остаётся минимальным (одна строка на сайт
//! вместо встраивания кода в файл канала).
//!
//! Источник истины — `reply_to_message.from.id` апдейса Telegram;
//! `bot_id` резолвится из `getMe` при подключении. Дублирования состояния
//! нет: флаг вычисляется на лету из входящего апдейта.

use serde_json::Value;

impl super::telegram::TelegramChannel {
    /// `true`, когда входящий апдейт — реплай на сообщение самого бота.
    /// Открывает голые подтверждения («да»/«yes») в подписанте
    /// ратификации: без реплая они неотличимы от разговорных.
    pub(crate) fn message_replies_to_bot(&self, message: &Value) -> bool {
        // Паттерн как в addressed_to_bot (telegram.rs): lock → deref →
        // Option::is_some_and; bot_id неизвестен (getMe ещё не прошёл) —
        // флаг честно false.
        let bot_id = *self.bot_id.lock();
        bot_id.is_some_and(|id| Self::is_reply_to_bot(message, id))
    }
}

#[cfg(test)]
mod tests {
    use super::super::telegram::TelegramChannel;
    use std::sync::Arc;

    fn channel_with_bot(bot_id: i64) -> TelegramChannel {
        let ch = TelegramChannel::new(
            "token".into(),
            "telegram_test_alias",
            Arc::new(|| vec!["*".into()]),
            false,
        );
        *ch.bot_id.lock() = Some(bot_id);
        ch
    }

    fn reply_update(parent_from_id: i64) -> serde_json::Value {
        serde_json::json!({
            "message_id": 10,
            "from": {"id": 5807828470i64},
            "chat": {"id": 1},
            "text": "да",
            "reply_to_message": {"message_id": 9, "from": {"id": parent_from_id}},
        })
    }

    #[test]
    fn reply_to_bot_detected() {
        let channel = channel_with_bot(4242);
        assert!(channel.message_replies_to_bot(&reply_update(4242)));
    }

    #[test]
    fn reply_to_someone_else_not_detected() {
        let channel = channel_with_bot(4242);
        assert!(!channel.message_replies_to_bot(&reply_update(999)));
    }

    #[test]
    fn plain_message_not_a_reply() {
        let channel = channel_with_bot(4242);
        let update = serde_json::json!({
            "message_id": 10,
            "from": {"id": 5807828470i64},
            "chat": {"id": 1},
            "text": "да",
        });
        assert!(!channel.message_replies_to_bot(&update));
    }
}
