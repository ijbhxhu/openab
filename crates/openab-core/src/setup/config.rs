//! Config generation and TOML serialization for the setup wizard.

/// Mask bot token in config output for preview
pub fn mask_bot_token(config: &str) -> String {
    config
        .lines()
        .map(|line| {
            if line.trim_start().starts_with("bot_token") {
                "bot_token = \"***\"".to_string()
            } else {
                line.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(serde::Serialize)]
pub(crate) struct ConfigToml {
    discord: DiscordConfigToml,
    agent: AgentConfigToml,
    pool: PoolConfigToml,
    reactions: ReactionsConfigToml,
}

#[derive(serde::Serialize)]
struct LineConfigFileToml {
    line: LineConfigToml,
    agent: AgentConfigToml,
    pool: PoolConfigToml,
    reactions: ReactionsConfigToml,
}

#[derive(serde::Serialize)]
struct DiscordConfigToml {
    bot_token: String,
    allowed_channels: Vec<String>,
}

#[derive(serde::Serialize)]
struct LineConfigToml {
    allow_all_users: bool,
    allowed_users: Vec<String>,
}

#[derive(serde::Serialize)]
struct AgentConfigToml {
    command: String,
    args: Vec<String>,
    working_dir: String,
}

#[derive(serde::Serialize)]
struct PoolConfigToml {
    max_sessions: usize,
    session_ttl_hours: u64,
}

#[derive(serde::Serialize)]
struct ReactionsConfigToml {
    enabled: bool,
    remove_after_reply: bool,
    emojis: EmojisToml,
    timing: TimingToml,
}

#[derive(serde::Serialize)]
struct EmojisToml {
    queued: String,
    thinking: String,
    tool: String,
    coding: String,
    web: String,
    done: String,
    error: String,
}

#[derive(serde::Serialize)]
struct TimingToml {
    debounce_ms: u64,
    stall_soft_ms: u64,
    stall_hard_ms: u64,
    done_hold_ms: u64,
    error_hold_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCredentialFormat {
    Environment,
    KubernetesSecret,
}

fn agent_config(agent_command: &str, working_dir: &str) -> AgentConfigToml {
    let (command, args): (&str, Vec<String>) = match agent_command {
        "kiro" => ("kiro-cli", vec!["acp".into(), "--trust-all-tools".into()]),
        "claude" => ("claude-agent-acp", vec![]),
        "codex" => ("codex-acp", vec![]),
        "gemini" => ("gemini", vec!["--acp".into()]),
        other => (other, vec![]),
    };
    AgentConfigToml {
        command: command.to_string(),
        args,
        working_dir: working_dir.to_string(),
    }
}

fn pool_config(max_sessions: usize, session_ttl_hours: u64) -> PoolConfigToml {
    PoolConfigToml {
        max_sessions,
        session_ttl_hours,
    }
}

fn reactions_config(enabled: bool) -> ReactionsConfigToml {
    ReactionsConfigToml {
        enabled,
        remove_after_reply: false,
        emojis: EmojisToml {
            queued: "👀".into(),
            thinking: "🤔".into(),
            tool: "🔥".into(),
            coding: "👨💻".into(),
            web: "⚡".into(),
            done: "🆗".into(),
            error: "😱".into(),
        },
        timing: TimingToml {
            debounce_ms: 700,
            stall_soft_ms: 10_000,
            stall_hard_ms: 30_000,
            done_hold_ms: 1_500,
            error_hold_ms: 2_500,
        },
    }
}

pub fn generate_config(
    bot_token: &str,
    agent_command: &str,
    channel_ids: Vec<String>,
    working_dir: &str,
    max_sessions: usize,
    session_ttl_hours: u64,
) -> String {
    let config = ConfigToml {
        discord: DiscordConfigToml {
            bot_token: bot_token.to_string(),
            allowed_channels: channel_ids,
        },
        agent: agent_config(agent_command, working_dir),
        pool: pool_config(max_sessions, session_ttl_hours),
        reactions: reactions_config(true),
    };
    toml::to_string_pretty(&config).expect("TOML serialization failed")
}

pub fn generate_line_config(
    allow_all_users: bool,
    allowed_users: Vec<String>,
    agent_command: &str,
    working_dir: &str,
    max_sessions: usize,
    session_ttl_hours: u64,
) -> String {
    let config = LineConfigFileToml {
        line: LineConfigToml {
            allow_all_users,
            allowed_users,
        },
        agent: agent_config(agent_command, working_dir),
        pool: pool_config(max_sessions, session_ttl_hours),
        // LINE has no message-reaction API. Keep status reactions disabled
        // instead of generating commands that its adapter must ignore.
        reactions: reactions_config(false),
    };
    toml::to_string_pretty(&config).expect("TOML serialization failed")
}

pub fn generate_line_credentials(
    channel_secret: &str,
    channel_access_token: &str,
    format: LineCredentialFormat,
) -> anyhow::Result<String> {
    for (name, value) in [
        ("LINE channel secret", channel_secret),
        ("LINE channel access token", channel_access_token),
    ] {
        if value.is_empty() {
            anyhow::bail!("{name} cannot be empty");
        }
        if value.contains(['\r', '\n', '\0']) {
            anyhow::bail!("{name} must not contain a newline or NUL byte");
        }
    }

    let (secret_key, token_key) = match format {
        LineCredentialFormat::Environment => ("LINE_CHANNEL_SECRET", "LINE_CHANNEL_ACCESS_TOKEN"),
        LineCredentialFormat::KubernetesSecret => {
            ("line-channel-secret", "line-channel-access-token")
        }
    };
    Ok(format!(
        "{secret_key}={channel_secret}\n{token_key}={channel_access_token}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_config_contains_sections() {
        let config = generate_config(
            "my_token",
            "claude",
            vec!["123".to_string()],
            "/home/agent",
            10,
            24,
        );
        assert!(config.contains("[discord]"));
        assert!(config.contains("[agent]"));
        assert!(config.contains("[pool]"));
        assert!(config.contains("[reactions]"));
        assert!(config.contains("[reactions.emojis]"));
        assert!(config.contains("[reactions.timing]"));
    }

    #[test]
    fn generate_config_kiro_working_dir() {
        let config = generate_config("tok", "kiro", vec!["ch".to_string()], "/home/agent", 10, 24);
        assert!(config.contains(r#"working_dir = "/home/agent""#));
        assert!(config.contains("acp"));
        assert!(config.contains("--trust-all-tools"));
    }

    #[test]
    fn generate_line_config_contains_explicit_trust_without_credentials() {
        let config = generate_line_config(
            false,
            vec!["U123".to_string()],
            "kiro",
            "/home/agent",
            10,
            24,
        );
        assert!(config.contains("[line]"));
        assert!(config.contains("allow_all_users = false"));
        assert!(config.contains("U123"));
        assert!(config.contains("enabled = false"));
        assert!(!config.contains("LINE_CHANNEL_SECRET"));
        assert!(!config.contains("LINE_CHANNEL_ACCESS_TOKEN"));
    }

    #[test]
    fn line_credentials_render_for_environment_and_kubernetes() {
        let env = generate_line_credentials("secret", "token", LineCredentialFormat::Environment)
            .unwrap();
        assert_eq!(
            env,
            "LINE_CHANNEL_SECRET=secret\nLINE_CHANNEL_ACCESS_TOKEN=token\n"
        );

        let k8s =
            generate_line_credentials("secret", "token", LineCredentialFormat::KubernetesSecret)
                .unwrap();
        assert_eq!(
            k8s,
            "line-channel-secret=secret\nline-channel-access-token=token\n"
        );
    }

    #[test]
    fn line_credentials_reject_multiline_values() {
        let err = generate_line_credentials(
            "secret\nINJECTED=value",
            "token",
            LineCredentialFormat::Environment,
        )
        .unwrap_err();
        assert!(err.to_string().contains("newline"));
    }
}
