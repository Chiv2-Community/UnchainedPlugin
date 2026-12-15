//! Shared messages rendered for the console, game chat and Discord.
use serenity::builder::{CreateEmbed, CreateEmbedFooter, CreateMessage};
use super::rich_text::Format;

pub use crate::unchained::events::rich_text::RichText;

#[derive(Clone, Debug, Default)]
pub struct BroadcastMessage {
    pub title: Option<RichText>,
    pub content: Option<RichText>,
    pub fields: Vec<(RichText, RichText)>,
    pub footer: Option<RichText>,
    pub color: Option<u32>,
}

impl BroadcastMessage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<RichText>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn content(mut self, content: impl Into<RichText>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn field(mut self, name: impl Into<RichText>, value: impl Into<RichText>) -> Self {
        self.fields.push((name.into(), value.into()));
        self
    }

    pub fn footer(mut self, footer: impl Into<RichText>) -> Self {
        self.footer = Some(footer.into());
        self
    }

    pub fn color(mut self, color: u32) -> Self {
        self.color = Some(color);
        self
    }

    pub fn to_plain_text(&self) -> String {
        let body = self.render_body(Format::Plain);
        match &self.title {
            Some(title) if body.is_empty() => title.to_plain_text(),
            Some(title) => format!("{}\n{body}", title.to_plain_text()),
            None => body,
        }
    }

    pub(crate) fn game_chat_parts(&self) -> (Option<String>, String) {
        (self.title.as_ref().map(RichText::to_game_chat), self.render_body(Format::Game))
    }

    fn render_body(&self, format: Format) -> String {
        let mut body = String::new();
        let lines = self.content.iter().map(|text| (None, text))
            .chain(self.fields.iter().map(|(name, value)| (Some(name), value)))
            .chain(self.footer.iter().map(|text| (None, text)));
        for (i, (name, value)) in lines.enumerate() {
            if i != 0 { body.push('\n'); }
            if let Some(name) = name {
                name.write_to(&mut body, format);
                body.push_str(": ");
            }
            value.write_to(&mut body, format);
        }
        body
    }
}

impl From<&BroadcastMessage> for CreateMessage {
    fn from(broadcast: &BroadcastMessage) -> Self {
        let message = CreateMessage::new();
        let BroadcastMessage { title, content, fields, footer, color } = broadcast;
        if title.is_none() && fields.is_empty() && footer.is_none() && color.is_none() {
            return match content {
                Some(text) => message.content(text.to_discord()),
                None => message,
            };
        }

        let mut embed = CreateEmbed::new();
        if let Some(title) = title {
            embed = embed.title(title.to_discord());
        }
        if let Some(content) = content {
            embed = embed.description(content.to_discord());
        }
        for (name, value) in fields {
            embed = embed.field(name.to_discord(), value.to_discord(), false);
        }
        if let Some(footer) = footer {
            embed = embed.footer(CreateEmbedFooter::new(footer.to_discord()));
        }
        if let Some(color) = color {
            embed = embed.color(*color);
        }
        message.embed(embed)
    }
}

impl<T: Into<RichText>> From<T> for BroadcastMessage {
    fn from(content: T) -> Self {
        Self::new().content(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted_message() -> BroadcastMessage {
        BroadcastMessage::new()
            .title(crate::rich_text!("**title**"))
            .content(crate::rich_text!("**body**"))
            .field(crate::rich_text!("**name**"), crate::rich_text!("**value**"))
            .footer(crate::rich_text!("**footer**"))
    }

    #[test]
    fn plain_and_game_body_preserve_field_order() {
        let message = formatted_message();
        assert_eq!(message.to_plain_text(), "title\nbody\nname: value\nfooter");
        assert_eq!(message.game_chat_parts(), (Some("title".into()), "body\nname: value\nfooter".into()));
    }

    #[test]
    fn empty_lines_and_literal_fields_keep_their_positions() {
        let message = BroadcastMessage::new().title("Help").content("");
        assert_eq!(message.to_plain_text(), "Help");
        let message = message.field("<name>", "A & B").field("empty", "").footer("");
        assert_eq!(message.to_plain_text(), "Help\n\n<name>: A & B\nempty: \n");
        assert_eq!(message.game_chat_parts().1, "\n&lt;name&gt;: A &amp; B\nempty: \n");
    }

    #[test]
    fn discord_embed_formats_each_field() {
        let discord = serde_json::to_value(CreateMessage::from(&formatted_message())).unwrap();
        let embed = &discord["embeds"][0];
        assert_eq!(embed["title"], "**title**");
        assert_eq!(embed["description"], "**body**");
        assert_eq!(embed["fields"][0]["name"], "**name**");
        assert_eq!(embed["fields"][0]["value"], "**value**");
        assert_eq!(embed["footer"]["text"], "**footer**");
    }

}
