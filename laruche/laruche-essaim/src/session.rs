use anyhow::Result;
use chrono::{DateTime, Utc};
use laruche_compaction::{
    CompactMetadata, CompactSummary, Compactor, Message as CompactMessage, Role, ToolResultStore,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: String, // "image", "audio", "file"
    pub mime_type: String,
    pub data: String, // Base64 data
    pub filename: Option<String>,
}

/// A single message in the conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", content = "content")]
pub enum Message {
    #[serde(rename = "system")]
    System(String),
    #[serde(rename = "user")]
    User(String),
    /// User message with multimodal attachments (images, audio, files)
    #[serde(rename = "user_multimodal")]
    UserMultimodal {
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
    },
    #[serde(rename = "assistant")]
    Assistant(String),
    /// A sanitized, user-visible agent step for restoring the workflow timeline.
    #[serde(rename = "thought")]
    Thought {
        phase: String,
        kind: String,
        text: String,
    },
    /// Exact first-turn payload, retained for the user-facing prompt inspector.
    #[serde(rename = "prompt_debug")]
    PromptDebug {
        payload: serde_json::Value,
        model: String,
        provider: String,
    },
    #[serde(rename = "tool_call")]
    ToolCall {
        name: String,
        args: serde_json::Value,
    },
    #[serde(rename = "observation")]
    Observation {
        tool: String,
        result: String,
        #[serde(default)]
        images: Vec<String>,
    },
}

/// A conversation session with persistence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub messages: Vec<Message>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub model: String,
    pub title: Option<String>,
    /// Owner user ID (None = legacy/anonymous session, visible to all)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<Uuid>,
    /// Optional session-specific working directory (for worktree isolation)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<PathBuf>,
    /// Tools injected so far in this conversation, in order of first need.
    /// Append-only: a tool that entered the prompt stays, so the tools section
    /// of the prompt keeps the same prefix from one turn to the next and a
    /// local engine reuses its cache instead of re-reading ten thousand tokens.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outils_session: Vec<String>,
    /// The full skills catalog has been shown in this conversation. Once true it
    /// stays in the prompt: a later small-talk turn must not swap it for the
    /// one-line pointer, which would rewrite the prefix for nothing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub catalogue_skills_montre: bool,
    /// Reactions the user left on assistant messages, keyed by message INDEX.
    ///
    /// A SIDE map rather than a field on `Message`: the variants are tuple-shaped and
    /// already serialized in every session file on disk, so widening them would make
    /// every existing session unreadable. Messages are append-only, so an index is a
    /// stable handle.
    ///
    /// Chat only. Reactions never reach the cognitive memory, the episodes or an
    /// outbound channel: they are a live steering signal for the next turn, not a fact
    /// worth remembering.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub reactions: std::collections::HashMap<usize, String>,
    /// The agent's OWN reaction on a USER message, keyed by that message's index.
    ///
    /// Separate from `reactions` (the user reacting to an answer) because the two live on
    /// opposite sides of the conversation and are restored onto different rows. It used to
    /// exist only as a transient `__agent_reaction__` event, so every reload - and every
    /// restart - dropped the emoji off the user's bubble for good.
    #[serde(default, skip_serializing_if = "std::collections::HashMap::is_empty")]
    pub reactions_agent: std::collections::HashMap<usize, String>,
    #[serde(skip)]
    file_path: Option<PathBuf>,
    #[serde(skip)]
    pub event_tx: Option<tokio::sync::broadcast::Sender<crate::ChatEvent>>,
}

fn approx_tokens(text: &str) -> usize {
    (text.len() / 4).max(1)
}

fn message_to_compact(idx: usize, msg: &Message) -> CompactMessage {
    let (role, content) = match msg {
        Message::System(text) => (Role::System, text.clone()),
        Message::User(text) => (Role::User, text.clone()),
        Message::UserMultimodal { text, attachments } => (
            Role::User,
            format!("{text}\n[{} attachment(s)]", attachments.len()),
        ),
        Message::Assistant(text) => (Role::Assistant, text.clone()),
        Message::Thought { phase, kind, text } => {
            (Role::System, format!("[Agent step {phase}/{kind}] {text}"))
        }
        Message::PromptDebug { .. } => (Role::System, "[Prompt inspector payload]".to_string()),
        Message::ToolCall { name, args } => {
            (Role::Assistant, format!("Tool call `{name}`: {args}"))
        }
        Message::Observation { tool, result, .. } => {
            (Role::Tool, format!("[Tool Result: {tool}]\n{result}"))
        }
    };
    CompactMessage {
        id: format!("m-{idx}"),
        approx_tokens: approx_tokens(&content),
        role,
        content,
    }
}

fn render_compact_summary(
    summary: &CompactSummary,
    tokens_before: usize,
    tokens_after_estimate: usize,
) -> String {
    let mut out = String::new();
    out.push_str("[Structured summary of the compacted conversation]\n");
    out.push_str(&format!(
        "Tokens: {tokens_before} -> ~{tokens_after_estimate}\n\n"
    ));
    out.push_str("## Primary request\n");
    out.push_str(&summary.primary_request);
    out.push_str("\n\n## Technical context\n");
    push_list(&mut out, &summary.technical_context);
    out.push_str("\n## Files and code\n");
    push_list(&mut out, &summary.files_and_code);
    out.push_str("\n## Errors and fixes\n");
    push_list(&mut out, &summary.errors_and_fixes);
    out.push_str("\n## Pending tasks\n");
    push_list(&mut out, &summary.pending_tasks);
    out.push_str("\n## Current work\n");
    out.push_str(&summary.current_work);
    out
}

fn push_list(out: &mut String, items: &[String]) {
    if items.is_empty() {
        out.push_str("- No element preserved.\n");
    } else {
        for item in items {
            out.push_str("- ");
            out.push_str(item);
            out.push('\n');
        }
    }
}

impl Session {
    /// Create a new empty session.
    pub fn new(model: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            messages: Vec::new(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            model: model.to_string(),
            title: None,
            user_id: None,
            working_dir: None,
            outils_session: Vec::new(),
            catalogue_skills_montre: false,
            reactions: std::collections::HashMap::new(),
            reactions_agent: std::collections::HashMap::new(),
            file_path: None,
            event_tx: None,
        }
    }

    /// Set or clear the reaction on message `index`. An empty `emoji` removes it,
    /// which is what a second click on the same reaction means.
    ///
    /// Returns false when the index does not point at an assistant message: only an
    /// answer can be reacted to, and a stale index from a client must not create a
    /// phantom entry that later shifts onto someone else's message.
    pub fn definir_reaction(&mut self, index: usize, emoji: &str) -> bool {
        if !matches!(self.messages.get(index), Some(Message::Assistant(_))) {
            return false;
        }
        if emoji.is_empty() {
            self.reactions.remove(&index);
        } else {
            self.reactions.insert(index, emoji.to_string());
        }
        true
    }

    /// Record the agent's reaction on the LAST user message.
    ///
    /// Anchored to the message index rather than appended to the text: the marker must
    /// never enter stored content, an episode or an outbound channel.
    pub fn definir_reaction_agent(&mut self, emoji: &str) -> bool {
        let Some(index) = self
            .messages
            .iter()
            .rposition(|m| matches!(m, Message::User(_) | Message::UserMultimodal { .. }))
        else {
            return false;
        };
        if emoji.is_empty() {
            self.reactions_agent.remove(&index);
        } else {
            self.reactions_agent.insert(index, emoji.to_string());
        }
        true
    }

    /// Remplace le texte du dernier message assistant par sa version nettoyee.
    ///
    /// La reaction etait retiree du texte DIFFUSE (l'evenement Done), mais le
    /// message avait deja ete pousse dans la session avec son `/haha` en tete. Au
    /// rechargement on relisait donc la commande brute au lieu de voir l'emoji sur
    /// la bulle. On nettoie ici la copie stockee, pour que le disque porte le meme
    /// texte que ce qui a ete montre.
    pub fn nettoyer_dernier_assistant(&mut self, texte: &str) -> bool {
        if let Some(Message::Assistant(t)) = self
            .messages
            .iter_mut()
            .rev()
            .find(|m| matches!(m, Message::Assistant(_)))
        {
            *t = texte.to_string();
            return true;
        }
        false
    }

    /// The reaction on the LAST assistant message, if the user left one.
    ///
    /// This is the only one that steers the next turn. An older reaction has already
    /// been acted on, and re-injecting it would keep apologising for a message that
    /// has since been superseded.
    pub fn reaction_derniere_reponse(&self) -> Option<&str> {
        let index = self
            .messages
            .iter()
            .rposition(|m| matches!(m, Message::Assistant(_)))?;
        self.reactions.get(&index).map(String::as_str)
    }

    /// Create a new session with a persistence path.
    pub fn new_with_path(model: &str, dir: &Path) -> Self {
        let mut session = Self::new(model);
        let file_path = dir.join(format!("{}.json", session.id));
        session.file_path = Some(file_path);
        session
    }

    /// Create a session with a specific ID and persistence path.
    pub fn new_with_id(id: Uuid, model: &str, dir: &Path) -> Self {
        let mut session = Self::new(model);
        session.id = id;
        session.file_path = Some(dir.join(format!("{}.json", id)));
        session
    }

    /// Add a user message (text only).
    pub fn ajouter_user(&mut self, text: &str) {
        self.messages.push(Message::User(text.to_string()));
        self.updated_at = Utc::now();
    }

    /// Add a user message with images (multimodal).
    pub fn ajouter_user_multimodal(&mut self, text: &str, attachments: Vec<Attachment>) {
        if attachments.is_empty() {
            self.ajouter_user(text);
        } else {
            self.messages.push(Message::UserMultimodal {
                text: text.to_string(),
                attachments,
            });
            self.updated_at = Utc::now();
        }
    }

    /// Add an assistant response.
    pub fn ajouter_assistant(&mut self, text: &str) {
        self.messages.push(Message::Assistant(text.to_string()));
        self.updated_at = Utc::now();
    }

    /// Records an attempted tool invocation so the agent workflow can be
    /// reconstructed after a browser refresh.
    pub fn ajouter_tool_call(&mut self, name: &str, args: serde_json::Value) {
        self.messages.push(Message::ToolCall {
            name: name.to_string(),
            args,
        });
        self.updated_at = Utc::now();
    }

    /// Records a sanitized agent step for the reloadable workflow timeline.
    pub fn ajouter_thought(&mut self, phase: &str, kind: &str, text: &str) {
        self.messages.push(Message::Thought {
            phase: phase.to_string(),
            kind: kind.to_string(),
            text: text.to_string(),
        });
        self.updated_at = Utc::now();
    }

    /// Stores the exact first-turn LLM payload for the prompt inspector after reload.
    pub fn ajouter_prompt_debug(
        &mut self,
        payload: serde_json::Value,
        model: String,
        provider: String,
    ) {
        self.messages.push(Message::PromptDebug {
            payload,
            model,
            provider,
        });
        self.updated_at = Utc::now();
    }

    /// Add a tool call observation (tool name + result).
    pub fn ajouter_observation(&mut self, tool: &str, result: &str) {
        self.ajouter_observation_avec_images(tool, result, vec![]);
    }

    pub fn ajouter_observation_avec_images(
        &mut self,
        tool: &str,
        result: &str,
        images: Vec<String>,
    ) {
        self.messages.push(Message::Observation {
            tool: tool.to_string(),
            result: result.to_string(),
            images,
        });
        self.updated_at = Utc::now();
    }

    /// Build the messages array for the Ollama /api/chat endpoint.
    /// Includes system prompt with tools schema, then the LAST `max_history` messages.
    /// This prevents context overflow on small models like Gemma 4 E4B.
    pub fn build_ollama_messages(&self, system_prompt: &str) -> Vec<serde_json::Value> {
        let mut msgs = vec![serde_json::json!({
            "role": "system",
            "content": system_prompt,
        })];

        // Limit history to avoid context overflow.
        // Keep the last N messages: enough for multi-turn but not too much for small models.
        let max_history = 30;
        let skip = if self.messages.len() > max_history {
            self.messages.len() - max_history
        } else {
            0
        };

        // If we skipped messages, add a summary reminder
        if skip > 0 {
            msgs.push(serde_json::json!({
                "role": "system",
                "content": format!(
                    "[Note: {} earlier messages were omitted to fit context. \
                     Focus on the recent conversation. You still have access to all your tools - \
                     use them when needed.]",
                    skip
                ),
            }));
        }

        for msg in self.messages.iter().skip(skip) {
            match msg {
                Message::System(text) => {
                    msgs.push(serde_json::json!({
                        "role": "system",
                        "content": text,
                    }));
                }
                Message::User(text) => {
                    msgs.push(serde_json::json!({
                        "role": "user",
                        "content": text,
                    }));
                }
                Message::UserMultimodal { text, attachments } => {
                    // Ollama multimodal format: images as base64 array (we extract only images for ollama)
                    let images: Vec<String> = attachments
                        .iter()
                        .filter(|a| a.kind == "image")
                        .map(|a| a.data.clone())
                        .collect();
                    msgs.push(serde_json::json!({
                        "role": "user",
                        "content": text,
                        "images": images,
                        "attachments": attachments,
                    }));
                }
                Message::Assistant(text) => {
                    // Strip <tool_call> blocks entirely from assistant text.
                    // The tool results are already stored as Observation messages.
                    let mut clean = text.clone();
                    while let Some(start) = clean.find("<tool_call>") {
                        if let Some(end) = clean.find("</tool_call>") {
                            let after = &clean[end + "</tool_call>".len()..];
                            clean = format!("{}{}", &clean[..start], after);
                        } else {
                            clean.truncate(start);
                            break;
                        }
                    }
                    let trimmed = clean.trim();
                    if !trimmed.is_empty() {
                        msgs.push(serde_json::json!({
                            "role": "assistant",
                            "content": trimmed,
                        }));
                    }
                }
                Message::Thought { .. } => {
                    // Workflow display metadata is not part of the model context.
                }
                Message::PromptDebug { .. } => {
                    // Debug snapshots are UI-only and must not enter the LLM context.
                }
                Message::ToolCall { name, args } => {
                    // Tool calls are part of the assistant message that triggered them
                    // Already included in the assistant text via <tool_call> tags
                    let _ = (name, args);
                }
                Message::Observation {
                    tool,
                    result,
                    images,
                } => {
                    // Observations from tools are injected as user messages.
                    // Truncate long results to prevent context explosion.
                    let truncated: String = result.chars().take(2000).collect();
                    let content = if result.len() > 2000 {
                        format!(
                            "[Tool Result: {}]\n{}...\n(truncated, {} chars total)",
                            tool,
                            truncated,
                            result.len()
                        )
                    } else {
                        format!("[Tool Result: {}]\n{}", tool, result)
                    };
                    if !images.is_empty() {
                        msgs.push(serde_json::json!({
                            "role": "user",
                            "content": content,
                            "images": images
                        }));
                    } else {
                        msgs.push(serde_json::json!({
                            "role": "user",
                            "content": content
                        }));
                    }
                }
            }
        }

        msgs
    }

    /// Strips the control prefixes a first user message carries, so they never end up
    /// in a conversation title.
    ///
    /// `/no_think` is injected by the server (`inject_no_think`), not typed by anyone:
    /// with the toggle on, every single conversation was titled "/no_think ..." and the
    /// directive also ate 9 of the 60 title characters. Exposed because titles recorded
    /// before this fix are already stored with the prefix, and the read paths clean them
    /// on the way out rather than migrating the files.
    pub fn nettoyer_titre(raw: &str) -> &str {
        let t = raw.trim_start();
        let Some(reste) = t.strip_prefix("/no_think") else {
            return t;
        };
        // Only when the directive stands alone. The injector writes a newline and a
        // person types a space, but "/no_thinking" is an ordinary word and must survive
        // intact - stripping on the bare prefix turned it into "ing".
        match reste.chars().next() {
            None => "",
            Some(c) if c.is_whitespace() => reste.trim_start(),
            Some(_) => t,
        }
    }

    /// Auto-generate a title from the first user message.
    pub fn auto_title(&mut self) {
        if self.title.is_some() {
            return;
        }
        // Bug fix: the chat stores user messages as `UserMultimodal` (not only `User`), so the
        // old version never found a title (everything became "Untitled"). Handle both cases,
        // strip the `[SYSTEM]...` suffix added to the prompt, and cut cleanly at 60 characters.
        for msg in &self.messages {
            let raw = match msg {
                Message::User(t) => t.as_str(),
                Message::UserMultimodal { text, .. } => text.as_str(),
                _ => continue,
            };
            let clean = raw.split("\n\n[SYSTEM]").next().unwrap_or(raw).trim();
            let clean = Self::nettoyer_titre(clean);
            if clean.is_empty() {
                continue;
            }
            let title: String = clean.chars().take(60).collect();
            self.title = Some(if clean.chars().count() > 60 {
                format!("{title}...")
            } else {
                title
            });
            return;
        }
    }

    /// Save session to JSONL file.
    pub fn sauvegarder(&self) -> Result<()> {
        let path = match &self.file_path {
            Some(p) => p,
            None => return Ok(()),
        };

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let json = serde_json::to_string(self)?;
        std::fs::write(path, json)?;
        tracing::debug!(session_id = %self.id, path = %path.display(), "Session saved");
        Ok(())
    }

    /// Load session from file.
    pub fn charger(path: &Path) -> Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let mut session: Session = serde_json::from_str(&content)?;
        session.file_path = Some(path.to_path_buf());
        Ok(session)
    }

    /// Compact conversation: keep only the last N message pairs to avoid context overflow.
    pub fn compacter(&mut self, garder_n_derniers: usize) {
        if self.messages.len() <= garder_n_derniers {
            return;
        }

        let original_len = self.messages.len();
        let store = ToolResultStore::new(self.tool_result_store_root());
        let mut messages = std::mem::take(&mut self.messages);
        for (idx, msg) in messages.iter_mut().enumerate() {
            if let Message::Observation { tool, result, .. } = msg {
                if let Ok(Some(stored)) =
                    store.persist_if_large(&format!("{}-{idx}-{tool}", self.id), result, 4_000)
                {
                    *result = format!(
                        "{}\n\n[Full result externalized: {} ({} bytes)]",
                        stored.preview,
                        stored.path.display(),
                        stored.original_bytes
                    );
                }
            }
        }

        let compact_messages: Vec<CompactMessage> = messages
            .iter()
            .enumerate()
            .map(|(idx, msg)| message_to_compact(idx, msg))
            .collect();
        let compacted = Compactor::new()
            .retain_recent_messages(garder_n_derniers)
            .compact(&compact_messages, CompactMetadata::default());

        let keep_from = messages.len().saturating_sub(garder_n_derniers.max(1));
        let mut kept = Vec::with_capacity(garder_n_derniers + 1);
        kept.push(Message::System(render_compact_summary(
            &compacted.summary,
            compacted.tokens_before,
            compacted.tokens_after_estimate,
        )));
        kept.extend(messages.drain(keep_from..));
        self.messages = kept;
        self.updated_at = Utc::now();
        tracing::info!(
            session_id = %self.id,
            removed = original_len.saturating_sub(self.messages.len()),
            remaining = self.messages.len(),
            tokens_before = compacted.tokens_before,
            tokens_after_estimate = compacted.tokens_after_estimate,
            "Session compacted"
        );
    }

    fn tool_result_store_root(&self) -> PathBuf {
        self.file_path
            .as_ref()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
            .join("tool-results")
            .join(self.id.to_string())
    }

    /// Number of messages.
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Replace the entire history with a new set of formatted messages
    /// (used after cognitive consolidation to restart from a fresh context).
    pub fn remplacer_historique(&mut self, messages: Vec<serde_json::Value>) {
        self.messages.clear();
        for msg in messages {
            let role = msg["role"].as_str().unwrap_or("user");
            let content = msg["content"].as_str().unwrap_or("");
            match role {
                "system" => self.messages.push(Message::System(content.to_string())),
                "user" => self.messages.push(Message::User(content.to_string())),
                "assistant" => self.messages.push(Message::Assistant(content.to_string())),
                _ => self.messages.push(Message::User(content.to_string())),
            }
        }
        self.updated_at = chrono::Utc::now();
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Fork (branch) a session: creates a copy with a new ID and all messages so far.
    pub fn fork(&self, model: &str, dir: &Path) -> Self {
        let mut forked = self.clone();
        forked.id = Uuid::new_v4();
        forked.file_path = Some(dir.join(format!("{}.json", forked.id)));
        forked.title = self.title.as_ref().map(|t| format!("{} (fork)", t));
        forked.created_at = Utc::now();
        forked.model = model.to_string();
        forked
    }

    /// Estimate the total token count of the session.
    pub fn estimated_tokens(&self) -> usize {
        let total_chars: usize = self
            .messages
            .iter()
            .map(|m| match m {
                Message::System(t) | Message::User(t) | Message::Assistant(t) => t.len(),
                Message::Thought { .. } => 0,
                Message::PromptDebug { .. } => 0,
                // An image is not text: a vision model turns it into a bounded
                // number of tokens (a few hundred to a few thousand), whatever
                // the size of its base64. Counting the base64 as characters
                // showed a 1920x1080 photo as 200k tokens, seven times the
                // window. Same bounded rule as the engine's own accountant
                // (`cout_chars` in laruche-butinage).
                Message::UserMultimodal { text, attachments } => {
                    text.len() + attachments.iter().map(|a| cout_piece_chars(a.data.len())).sum::<usize>()
                }
                Message::ToolCall { name, args } => name.len() + args.to_string().len(),
                Message::Observation { tool, result, images, .. } => {
                    tool.len() + result.len() + images.iter().map(|i| cout_piece_chars(i.len())).sum::<usize>()
                }
            })
            .sum();
        total_chars / 4
    }
}

/// Characters "worth" of one attachment for the token estimate: bounded, like
/// the engine's accountant, so a photo never reads as a novel.
fn cout_piece_chars(octets_base64: usize) -> usize {
    (octets_base64 / 8).clamp(2048, 16_384)
}

#[cfg(test)]
mod tests_titre {
    use super::Session;

    #[test]
    fn retire_le_prefixe_injecte() {
        // Ce que `inject_no_think` ecrit reellement.
        assert_eq!(
            Session::nettoyer_titre("/no_think\nQue sais tu de moi ?"),
            "Que sais tu de moi ?"
        );
        // Tape a la main, avec une espace.
        assert_eq!(
            Session::nettoyer_titre("/no_think liste les missions"),
            "liste les missions"
        );
        // Seul sur sa ligne, sans rien derriere.
        assert_eq!(Session::nettoyer_titre("/no_think"), "");
    }

    #[test]
    fn laisse_le_reste_intact() {
        assert_eq!(
            Session::nettoyer_titre("meteo a cannes stp"),
            "meteo a cannes stp"
        );
        // Un mot qui commence pareil ne doit pas etre ampute.
        assert_eq!(
            Session::nettoyer_titre("/no_thinking est un mot"),
            "/no_thinking est un mot"
        );
    }
}
