//! Interactive setup wizard TUI and Discord API client.

use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::setup::config::{
    generate_config, generate_line_config, generate_line_credentials, mask_bot_token,
    LineCredentialFormat,
};
use crate::setup::validate::{validate_bot_token, validate_channel_id};

const LINE_API_BASE: &str = "https://api.line.me";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SetupPlatform {
    Discord,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeploymentTarget {
    Local,
    Docker,
    Kubernetes,
}

#[derive(Debug, serde::Deserialize)]
struct LineBotInfo {
    #[serde(rename = "userId")]
    user_id: String,
    #[serde(rename = "displayName")]
    display_name: String,
}

#[derive(Debug, serde::Deserialize)]
struct LineWebhookTest {
    success: bool,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    detail: String,
}

struct LineClient {
    token: String,
    api_base: String,
    http: reqwest::blocking::Client,
}

impl LineClient {
    fn new(token: &str) -> anyhow::Result<Self> {
        Self::with_api_base(token, LINE_API_BASE)
    }

    fn with_api_base(token: &str, api_base: &str) -> anyhow::Result<Self> {
        Ok(Self {
            token: token.to_string(),
            api_base: api_base.trim_end_matches('/').to_string(),
            http: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()?,
        })
    }

    fn verify_token(&self) -> anyhow::Result<LineBotInfo> {
        let response = self
            .http
            .get(format!("{}/v2/bot/info", self.api_base))
            .bearer_auth(&self.token)
            .send()
            .map_err(|e| anyhow::anyhow!("failed to call LINE bot info API: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            anyhow::bail!("LINE access token verification failed: HTTP {status}");
        }
        response
            .json()
            .map_err(|e| anyhow::anyhow!("invalid LINE bot info response: {e}"))
    }

    fn set_and_test_webhook(&self, webhook_url: &str) -> anyhow::Result<()> {
        let parsed = reqwest::Url::parse(webhook_url)
            .map_err(|e| anyhow::anyhow!("invalid LINE webhook URL: {e}"))?;
        if parsed.scheme() != "https" && self.api_base == LINE_API_BASE {
            anyhow::bail!("LINE webhook URL must use HTTPS");
        }

        let response = self
            .http
            .put(format!("{}/v2/bot/channel/webhook/endpoint", self.api_base))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "endpoint": webhook_url }))
            .send()
            .map_err(|e| anyhow::anyhow!("failed to set LINE webhook: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            anyhow::bail!("LINE webhook registration failed: HTTP {status}: {body}");
        }

        let response = self
            .http
            .post(format!("{}/v2/bot/channel/webhook/test", self.api_base))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "endpoint": webhook_url }))
            .send()
            .map_err(|e| anyhow::anyhow!("failed to test LINE webhook: {e}"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().unwrap_or_default();
            anyhow::bail!("LINE webhook test failed: HTTP {status}: {body}");
        }
        let result: LineWebhookTest = response
            .json()
            .map_err(|e| anyhow::anyhow!("invalid LINE webhook test response: {e}"))?;
        if !result.success {
            let reason = if result.detail.is_empty() {
                result.reason
            } else {
                format!("{}: {}", result.reason, result.detail)
            };
            anyhow::bail!("LINE could not reach the webhook endpoint: {reason}");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Color codes (ANSI)
// ---------------------------------------------------------------------------

const C: Colors = Colors {
    reset: "\x1b[0m",
    bold: "\x1b[1m",
    cyan: "\x1b[36m",
    green: "\x1b[32m",
    red: "\x1b[31m",
    yellow: "\x1b[33m",
    magenta: "\x1b[35m",
};

struct Colors {
    reset: &'static str,
    bold: &'static str,
    cyan: &'static str,
    green: &'static str,
    red: &'static str,
    yellow: &'static str,
    magenta: &'static str,
}

const BORDER: char = '═';

macro_rules! cprintln {
    ($color:expr, $fmt:expr) => {{
        println!("{}{}{}", $color, $fmt, C.reset);
    }};
    ($color:expr, $fmt:expr, $($arg:tt)*) => {{
        println!("{}{}{}", $color, format!($fmt, $($arg)*), C.reset);
    }};
}

// ---------------------------------------------------------------------------
// Input helpers
// ---------------------------------------------------------------------------

fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn prompt(prompt_text: &str) -> String {
    print!("{}{}: {}", C.yellow, prompt_text, C.reset);
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
    input.trim().to_string()
}

fn prompt_default(prompt_text: &str, default: &str) -> String {
    print!("{}{} [{}]: {}", C.yellow, prompt_text, default, C.reset);
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
    let input = input.trim();
    if input.is_empty() {
        default.to_string()
    } else {
        input.to_string()
    }
}

fn prompt_password(prompt_text: &str) -> String {
    print!("{}{}: ", C.yellow, prompt_text);
    io::stdout().flush().ok();
    rpassword::read_password().unwrap_or_default()
}

fn prompt_yes_no(prompt_text: &str, default: bool) -> bool {
    let default_str = if default { "Y/n" } else { "y/N" };
    loop {
        print!("{}{} [{}]: ", C.yellow, prompt_text, default_str,);
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin().read_line(&mut input).ok();
        let input = input.trim().to_lowercase();
        if input.is_empty() {
            return default;
        }
        match input.as_str() {
            "y" | "yes" => return true,
            "n" | "no" => return false,
            _ => cprintln!(C.red, "Please enter 'y' or 'n'"),
        }
    }
}

fn prompt_choice(prompt_text: &str, choices: &[&str]) -> usize {
    println!();
    cprintln!(C.cyan, "{}", prompt_text);
    for (i, choice) in choices.iter().enumerate() {
        println!("  {}. {}", i + 1, choice);
    }
    print!("{}Select [1-{}]: {}", C.yellow, choices.len(), C.reset);
    io::stdout().flush().ok();
    loop {
        let mut input = String::new();
        io::stdin().read_line(&mut input).ok();
        match input.trim().parse::<usize>() {
            Ok(n) if n >= 1 && n <= choices.len() => return n - 1,
            _ => {
                print!("{}Select [1-{}]: {}", C.yellow, choices.len(), C.reset);
                io::stdout().flush().ok();
            }
        }
    }
}

fn prompt_checklist(prompt_text: &str, items: &[&str]) -> Vec<usize> {
    println!();
    cprintln!(C.cyan, "{}", prompt_text);
    for (i, item) in items.iter().enumerate() {
        println!("  [{}] {}", i + 1, item);
    }
    println!();
    print!(
        "{}Enter numbers separated by commas (e.g. 1,3,5) or press Enter for all: {}",
        C.yellow, C.reset
    );
    io::stdout().flush().ok();
    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
    let input = input.trim();
    if input.is_empty() {
        return (0..items.len()).collect();
    }
    input
        .split(',')
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .filter(|n| *n >= 1 && *n <= items.len())
        .map(|n| n - 1)
        .collect()
}

// ---------------------------------------------------------------------------
// Box drawing helpers
// ---------------------------------------------------------------------------

fn print_box(lines: &[&str]) {
    let width = lines
        .iter()
        .map(|l| unicode_width::UnicodeWidthStr::width(&**l))
        .max()
        .unwrap_or(60);
    let width = width.clamp(60, 76);
    println!();
    cprintln!(
        C.cyan,
        "{}",
        "╔".to_string() + &BORDER.to_string().repeat(width + 2) + "╗"
    );
    for line in lines {
        let padded = format!(" {:<width$} ", format!("{}", line), width = width);
        print!("{}", C.cyan);
        print!("║");
        print!("{}{}", C.reset, padded);
        print!("{}", C.cyan);
        println!("║");
    }
    cprintln!(
        C.cyan,
        "{}",
        "╚".to_string() + &BORDER.to_string().repeat(width + 2) + "╝"
    );
    println!();
}

// ---------------------------------------------------------------------------
// Discord API client (uses reqwest — no ureq dependency)
// ---------------------------------------------------------------------------

struct DiscordClient {
    token: String,
    http: reqwest::blocking::Client,
}

impl DiscordClient {
    fn new(token: &str) -> Self {
        Self {
            token: token.to_string(),
            http: reqwest::blocking::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .expect("static HTTP client must build"),
        }
    }

    /// Verify token by fetching bot info
    fn verify_token(&self) -> anyhow::Result<(String, String)> {
        let resp = self
            .http
            .get("https://discord.com/api/v10/users/@me")
            .header("Authorization", format!("Bot {}", self.token))
            .header("User-Agent", "OpenAB setup wizard")
            .send()?;
        if !resp.status().is_success() {
            anyhow::bail!("Token verification failed: HTTP {}", resp.status());
        }
        #[derive(serde::Deserialize)]
        struct MeResponse {
            id: String,
            username: String,
        }
        let me: MeResponse = resp.json()?;
        Ok((me.id, me.username))
    }

    /// Fetch guilds the bot is in
    fn fetch_guilds(&self) -> anyhow::Result<Vec<(String, String)>> {
        let resp = self
            .http
            .get("https://discord.com/api/v10/users/@me/guilds")
            .header("Authorization", format!("Bot {}", self.token))
            .header("User-Agent", "OpenAB setup wizard")
            .send()?;
        if !resp.status().is_success() {
            anyhow::bail!("Failed to fetch guilds: HTTP {}", resp.status());
        }
        #[derive(serde::Deserialize)]
        struct Guild {
            id: String,
            name: String,
        }
        let guilds: Vec<Guild> = resp.json()?;
        Ok(guilds.into_iter().map(|g| (g.id, g.name)).collect())
    }

    /// Fetch channels in a guild
    fn fetch_channels(&self, guild_id: &str) -> anyhow::Result<Vec<(String, String, String)>> {
        let url = format!("https://discord.com/api/v10/guilds/{}/channels", guild_id);
        let resp = self
            .http
            .get(&url)
            .header("Authorization", format!("Bot {}", self.token))
            .header("User-Agent", "OpenAB setup wizard")
            .send()?;
        if !resp.status().is_success() {
            anyhow::bail!("Failed to fetch channels: HTTP {}", resp.status());
        }
        #[derive(serde::Deserialize)]
        struct Channel {
            id: String,
            #[serde(rename = "type")]
            kind: u8,
            name: String,
        }
        let channels: Vec<Channel> = resp.json()?;
        // type 0 = text channel
        Ok(channels
            .into_iter()
            .filter(|c| c.kind == 0)
            .map(|c| (c.id, c.name, guild_id.to_string()))
            .collect())
    }
}

// ---------------------------------------------------------------------------
// Section 1: Discord Bot Setup Guide
// ---------------------------------------------------------------------------

fn section_discord_guide() {
    print_box(&[
        "Discord Bot Setup Guide",
        "",
        "1. Go to: https://discord.com/developers/applications",
        "2. Click 'New Application' -> name it (e.g. OpenAB)",
        "3. Bot -> Reset Token -> COPY the token",
        "",
        "4. Enable Privileged Gateway Intents:",
        "   - Message Content Intent",
        "   - Guild Members Intent",
        "",
        "5. OAuth2 -> URL Generator:",
        "   - SCOPES: bot",
        "   - BOT PERMISSIONS:",
        "     Send Messages | Embed Links | Attach Files",
        "     Read Message History | Add Reactions",
        "     Use Slash Commands",
        "",
        "6. Visit the generated URL -> add bot to your server",
    ]);
}

// ---------------------------------------------------------------------------
// Section 2: Channel Selection
// ---------------------------------------------------------------------------

fn section_channels(client: &DiscordClient) -> anyhow::Result<Vec<String>> {
    println!();
    cprintln!(C.bold, "--- Step 2: Allowed Channels ---");
    println!();

    print!("  Fetching servers... ");
    io::stdout().flush().ok();
    let guilds = client.fetch_guilds()?;
    cprintln!(C.green, "OK Found {} server(s)", guilds.len());
    println!();

    if guilds.is_empty() {
        cprintln!(C.yellow, "  No servers found. Enter channel IDs manually.");
        let input = prompt("  Channel ID(s), comma-separated");
        let ids: Vec<String> = input
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        for id in &ids {
            validate_channel_id(id)?;
        }
        return Ok(ids);
    }

    let guild_names: Vec<&str> = guilds.iter().map(|(_, n)| n.as_str()).collect();
    let guild_idx = prompt_choice("  Select server:", &guild_names);
    let (guild_id, guild_name) = &guilds[guild_idx];

    print!("  Fetching channels in '{}'... ", guild_name);
    io::stdout().flush().ok();
    let channels = client.fetch_channels(guild_id)?;
    cprintln!(C.green, "OK Found {} channel(s)", channels.len());
    println!();

    if channels.is_empty() {
        cprintln!(
            C.yellow,
            "  No text channels found. Enter channel IDs manually."
        );
        let input = prompt("  Channel ID(s), comma-separated");
        let ids: Vec<String> = input
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        for id in &ids {
            validate_channel_id(id)?;
        }
        return Ok(ids);
    }

    let channel_names: Vec<String> = channels.iter().map(|(_, n, _)| format!("#{}", n)).collect();
    let channel_names_refs: Vec<&str> = channel_names.iter().map(|s| s.as_str()).collect();

    let selected = prompt_checklist("  Select channels (by number):", &channel_names_refs);
    let selected_ids: Vec<String> = selected.iter().map(|&i| channels[i].0.clone()).collect();

    println!();
    cprintln!(C.green, "  Selected {} channel(s)", selected_ids.len());
    for id in &selected_ids {
        if let Some((_, name, _)) = channels.iter().find(|(cid, _, _)| cid == id) {
            println!("    * #{}", name);
        } else {
            println!("    * {}", id);
        }
    }
    println!();

    Ok(selected_ids)
}

// ---------------------------------------------------------------------------
// Section 3: Agent Configuration
// ---------------------------------------------------------------------------

fn section_agent() -> (String, String, DeploymentTarget) {
    println!();
    cprintln!(C.bold, "--- Step 3: Agent Configuration ---");
    println!();

    print_box(&[
        "Agent Installation Guide",
        "",
        "claude:  npm install -g @anthropic-ai/claude-code",
        "kiro:    npm install -g @koryhutchison/kiro-cli",
        "codex:   npm install -g @openai/codex @agentclientprotocol/codex-acp",
        "gemini:  npm install -g @google/gemini-cli",
        "",
        "Make sure the agent is in your PATH before continuing.",
    ]);
    println!();

    let choices = ["claude", "kiro", "codex", "gemini"];
    let idx = prompt_choice("  Select agent:", &choices);
    let agent = choices[idx];

    let deploy_choices = ["Local (current directory)", "Docker", "Kubernetes / Helm"];
    let deploy_idx = prompt_choice("  Deployment target:", &deploy_choices);
    let target = match deploy_idx {
        0 => DeploymentTarget::Local,
        1 => DeploymentTarget::Docker,
        _ => DeploymentTarget::Kubernetes,
    };
    let default_dir = match (target, agent) {
        (DeploymentTarget::Local, _) => ".",
        (_, "kiro") => "/home/agent",
        (_, _) => "/home/node",
    };

    let working_dir = prompt_default("  Working directory", default_dir);

    cprintln!(C.green, "  Agent: {} | Working dir: {}", agent, working_dir);
    println!();

    (agent.to_string(), working_dir, target)
}

fn section_line_guide() {
    print_box(&[
        "LINE Bot Setup Guide",
        "",
        "1. Open https://developers.line.biz/console/",
        "2. Create or select a Messaging API channel",
        "3. Basic settings -> copy Channel secret",
        "4. Messaging API -> issue Channel access token",
        "5. Disable LINE auto-reply messages",
        "",
        "The wizard validates the access token and keeps both credentials",
        "outside config.toml.",
    ]);
}

fn parse_csv(input: &str) -> Vec<String> {
    input
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

// ---------------------------------------------------------------------------
// Section 4: Pool Settings
// ---------------------------------------------------------------------------

fn section_pool() -> (usize, u64) {
    println!();
    cprintln!(C.bold, "--- Step 4: Session Pool ---");
    println!();

    let max_sessions: usize = prompt_default("  Max sessions", "10").parse().unwrap_or(10);
    let ttl_hours: u64 = prompt_default("  Session TTL (hours)", "24")
        .parse()
        .unwrap_or(24);

    cprintln!(
        C.green,
        "  Max sessions: {} | TTL: {}h",
        max_sessions,
        ttl_hours
    );
    println!();

    (max_sessions, ttl_hours)
}

// ---------------------------------------------------------------------------
// Preview & Save
// ---------------------------------------------------------------------------

fn section_preview_and_save(config_content: &str, output_path: &PathBuf) -> anyhow::Result<()> {
    println!();
    cprintln!(C.bold, "--- Preview ---");
    println!();
    println!("{}", mask_bot_token(config_content));
    println!();

    if output_path.exists() && !prompt_yes_no("  File exists. Overwrite?", false) {
        println!("  Saving cancelled.");
        return Ok(());
    }

    std::fs::write(output_path, config_content)?;
    cprintln!(C.green, "OK config.toml saved to {}", output_path.display());
    println!();

    Ok(())
}

fn write_secret_file(path: &Path, content: &str) -> anyhow::Result<()> {
    let mut options = OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(content.as_bytes())?;
    file.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn default_line_secret_path(config_path: &Path, target: DeploymentTarget) -> PathBuf {
    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    let filename = match target {
        DeploymentTarget::Kubernetes => "line-credentials.env",
        DeploymentTarget::Local | DeploymentTarget::Docker => ".env.openab-line",
    };
    parent.join(filename)
}

fn save_line_credentials(path: &Path, content: &str) -> anyhow::Result<bool> {
    if path.exists() && !prompt_yes_no("  Credential file exists. Overwrite?", false) {
        cprintln!(C.yellow, "  Credential file was not changed.");
        return Ok(false);
    }
    write_secret_file(path, content)?;
    cprintln!(
        C.green,
        "OK LINE credentials saved securely to {}",
        path.display()
    );
    Ok(true)
}

// ---------------------------------------------------------------------------
// Non-interactive guidance
// ---------------------------------------------------------------------------

fn print_noninteractive_guide() {
    print_box(&[
        "Non-Interactive Mode",
        "",
        "The interactive wizard requires a terminal.",
        "Create config.toml manually, then run:",
        "",
        "  openab run config.toml",
        "",
        "Config format reference:",
        "  [discord]",
        "  bot_token = \"YOUR_BOT_TOKEN\"",
        "  allowed_channels = [\"CHANNEL_ID\"]",
        "",
        "  [agent]",
        "  command = \"kiro-cli\"",
        "  args = [\"acp\", \"--trust-all-tools\"]",
        "  working_dir = \"/home/agent\"",
        "",
        "  [pool]",
        "  max_sessions = 10",
        "  session_ttl_hours = 24",
        "",
        "  [reactions]",
        "  enabled = true",
        "  remove_after_reply = false",
        "  ...",
    ]);
}

// ---------------------------------------------------------------------------
// Next steps printer
// ---------------------------------------------------------------------------

fn print_discord_next_steps(agent: &str, output_path: &Path, target: DeploymentTarget) {
    println!();
    cprintln!(C.bold, "--- Next Steps ---");
    println!();

    if target == DeploymentTarget::Local {
        match agent {
            "kiro" => {
                cprintln!(
                    C.cyan,
                    "  1. Install kiro-cli (see https://kiro.dev for installer)"
                );
                cprintln!(C.cyan, "  2. Authenticate:");
                println!("       kiro-cli login --use-device-flow");
            }
            "claude" => {
                cprintln!(C.cyan, "  1. Install Claude Code + ACP adapter:");
                println!("       npm install -g @anthropic-ai/claude-code @agentclientprotocol/claude-agent-acp");
                cprintln!(C.cyan, "  2. Authenticate:");
                println!("       claude auth login");
            }
            "codex" => {
                cprintln!(C.cyan, "  1. Install Codex CLI + ACP adapter:");
                println!("       npm install -g @openai/codex @agentclientprotocol/codex-acp");
                cprintln!(C.cyan, "  2. Authenticate:");
                println!("       codex login --device-auth");
            }
            "gemini" => {
                cprintln!(C.cyan, "  1. Install Gemini CLI:");
                println!("       npm install -g @google/gemini-cli");
                cprintln!(
                    C.cyan,
                    "  2. Authenticate via Google OAuth, or set GEMINI_API_KEY in config.toml"
                );
            }
            _ => {}
        }

        println!();
        cprintln!(C.green, "  3. Run the bot:");
        println!("       cargo run -- run {}", output_path.display());
    } else if target == DeploymentTarget::Kubernetes {
        cprintln!(
            C.cyan,
            "  Docker image already bundles the agent CLI and ACP adapter."
        );
        println!();
        cprintln!(C.cyan, "  1. Deploy with Helm (or your preferred method):");
        println!("       helm install openab openab/openab \\");
        println!(
            "         --set agents.{}.discord.botToken=\"$BOT_TOKEN\"",
            agent
        );
        println!();
        cprintln!(
            C.cyan,
            "  2. Authenticate inside the pod (first time only):"
        );
        match agent {
            "kiro" => println!(
                "       kubectl exec -it deployment/openab-kiro -- kiro-cli login --use-device-flow"
            ),
            "claude" => {
                println!("       kubectl exec -it deployment/openab-claude -- claude auth login")
            }
            "codex" => println!(
                "       kubectl exec -it deployment/openab-codex -- codex login --device-auth"
            ),
            "gemini" => {
                println!("       Set GEMINI_API_KEY via secret, or exec into the pod for OAuth")
            }
            _ => {}
        }
        println!();
        cprintln!(C.green, "  See README for full Helm options.");
    } else {
        cprintln!(
            C.cyan,
            "  Run the bundled image with your generated config:"
        );
        println!(
            "       docker run --rm -v \"{}:/etc/openab/config.toml:ro\" ghcr.io/openabdev/openab-{}:latest",
            output_path.display(),
            agent
        );
    }
    println!();
}

fn print_line_next_steps(
    agent: &str,
    output_path: &Path,
    secret_path: &Path,
    target: DeploymentTarget,
    webhook_url: Option<&str>,
) {
    println!();
    cprintln!(C.bold, "--- Next Steps ---");
    println!();

    match target {
        DeploymentTarget::Local => {
            cprintln!(C.cyan, "  1. Load the LINE credentials:");
            println!("       set -a; . {}; set +a", secret_path.display());
            cprintln!(C.cyan, "  2. Run OpenAB with LINE support:");
            println!(
                "       cargo run --features line -- run {}",
                output_path.display()
            );
        }
        DeploymentTarget::Docker => {
            cprintln!(C.cyan, "  Run the unified image with the generated files:");
            println!("       docker run --rm -p 8080:8080 \\");
            println!("         --env-file {} \\", secret_path.display());
            println!(
                "         -v \"{}:/etc/openab/config.toml:ro\" \\",
                output_path.display()
            );
            println!("         ghcr.io/openabdev/openab-{agent}:latest");
        }
        DeploymentTarget::Kubernetes => {
            cprintln!(C.cyan, "  1. Import credentials into Kubernetes:");
            println!("       kubectl create namespace openab --dry-run=client -o yaml | kubectl apply -f -");
            println!("       kubectl create secret generic openab-line-credentials \\");
            println!(
                "         --namespace openab --from-env-file={} \\",
                secret_path.display()
            );
            println!("         --dry-run=client -o yaml | kubectl apply -f -");
            cprintln!(C.cyan, "  2. Install the LINE chart:");
            println!("       helm upgrade --install openab-line ./charts/openab-line \\");
            println!("         --namespace openab --set existingSecret=openab-line-credentials");
        }
    }

    println!();
    if webhook_url.is_none() {
        cprintln!(
            C.yellow,
            "  Configure the public HTTPS URL after deployment: /webhook/line"
        );
    }
    cprintln!(
        C.yellow,
        "  Delete {} after importing it into your deployment secret store.",
        secret_path.display()
    );
    println!();
}

// ---------------------------------------------------------------------------
// Main wizard entry point
// ---------------------------------------------------------------------------

fn run_discord_setup(output_path: Option<PathBuf>) -> anyhow::Result<()> {
    section_discord_guide();
    println!();
    let bot_token = prompt_password("  Bot Token (or press Enter to skip)");
    if bot_token.is_empty() {
        cprintln!(C.yellow, "  Skipped. Set bot_token manually in config.toml");
        println!();
        cprintln!(
            C.green,
            "  Setup complete! Edit config.toml to add your bot token."
        );
        return Ok(());
    }
    validate_bot_token(&bot_token)?;

    let client = DiscordClient::new(&bot_token);
    print!("  Verifying token with Discord API... ");
    io::stdout().flush().ok();
    let (_bot_id, bot_username) = client.verify_token()?;
    cprintln!(C.green, "OK Logged in as {}", bot_username);

    // Step 2: Channels
    let channel_ids = match section_channels(&client) {
        Ok(ids) if !ids.is_empty() => ids,
        Ok(_) => {
            cprintln!(C.yellow, "  No channels selected.");
            vec![]
        }
        Err(e) => {
            cprintln!(C.yellow, "  Channel fetch failed: {}. Enter manually.", e);
            let input = prompt("  Channel ID(s), comma-separated");
            let ids: Vec<String> = input
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            for id in &ids {
                validate_channel_id(id).map_err(|e| anyhow::anyhow!("{}", e))?;
            }
            ids
        }
    };

    // Step 3: Agent
    let (agent, working_dir, target) = section_agent();

    // Step 4: Pool
    let (max_sessions, ttl_hours) = section_pool();

    // Generate
    let config_content = generate_config(
        &bot_token,
        &agent,
        channel_ids,
        &working_dir,
        max_sessions,
        ttl_hours,
    );

    // Output
    let output_path = output_path.unwrap_or_else(|| PathBuf::from("config.toml"));
    section_preview_and_save(&config_content, &output_path)?;

    print_discord_next_steps(&agent, &output_path, target);

    Ok(())
}

fn run_line_setup(
    output_path: Option<PathBuf>,
    secrets_output: Option<PathBuf>,
    webhook_url: Option<String>,
) -> anyhow::Result<()> {
    section_line_guide();
    println!();
    let channel_secret = prompt_password("  LINE Channel secret");
    let channel_access_token = prompt_password("  LINE Channel access token");
    // Validate shape before making any network call or writing files.
    generate_line_credentials(
        &channel_secret,
        &channel_access_token,
        LineCredentialFormat::Environment,
    )?;

    let client = LineClient::new(&channel_access_token)?;
    print!("  Verifying token with LINE API... ");
    io::stdout().flush().ok();
    let bot = client.verify_token()?;
    cprintln!(
        C.green,
        "OK Logged in as {} ({})",
        bot.display_name,
        bot.user_id
    );

    println!();
    let allow_all_users = prompt_yes_no(
        "  Allow all LINE users? Only use this for development",
        false,
    );
    let allowed_users = if allow_all_users {
        Vec::new()
    } else {
        parse_csv(&prompt(
            "  Allowed LINE user IDs, comma-separated (empty = deny all)",
        ))
    };
    if !allow_all_users && allowed_users.is_empty() {
        cprintln!(
            C.yellow,
            "  LINE is configured deny-all. Add a user ID before expecting replies."
        );
    }

    let (agent, working_dir, target) = section_agent();
    let (max_sessions, ttl_hours) = section_pool();
    let config_content = generate_line_config(
        allow_all_users,
        allowed_users,
        &agent,
        &working_dir,
        max_sessions,
        ttl_hours,
    );

    let output_path = output_path.unwrap_or_else(|| PathBuf::from("config.toml"));
    section_preview_and_save(&config_content, &output_path)?;

    let secret_format = if target == DeploymentTarget::Kubernetes {
        LineCredentialFormat::KubernetesSecret
    } else {
        LineCredentialFormat::Environment
    };
    let credential_content =
        generate_line_credentials(&channel_secret, &channel_access_token, secret_format)?;
    let secret_path =
        secrets_output.unwrap_or_else(|| default_line_secret_path(&output_path, target));
    if !save_line_credentials(&secret_path, &credential_content)? {
        return Ok(());
    }

    let webhook_url = webhook_url.or_else(|| {
        let entered =
            prompt("  Public LINE webhook URL (HTTPS; press Enter to configure after deployment)");
        (!entered.is_empty()).then_some(entered)
    });
    if let Some(ref url) = webhook_url {
        print!("  Registering and testing LINE webhook... ");
        io::stdout().flush().ok();
        match client.set_and_test_webhook(url) {
            Ok(()) => cprintln!(C.green, "OK {}", url),
            Err(error) => cprintln!(
                C.yellow,
                "WARNING: webhook setup did not complete: {}",
                error
            ),
        }
    }

    print_line_next_steps(
        &agent,
        &output_path,
        &secret_path,
        target,
        webhook_url.as_deref(),
    );

    Ok(())
}

pub fn run_setup(
    output_path: Option<PathBuf>,
    platform: Option<SetupPlatform>,
    secrets_output: Option<PathBuf>,
    webhook_url: Option<String>,
) -> anyhow::Result<()> {
    if !is_interactive() {
        print_noninteractive_guide();
        return Ok(());
    }

    println!();
    cprintln!(
        C.magenta,
        "============================================================"
    );
    cprintln!(
        C.magenta,
        "           OpenAB Interactive Setup Wizard                  "
    );
    cprintln!(
        C.magenta,
        "============================================================"
    );

    let platform = platform.unwrap_or_else(|| {
        let choices = ["Discord", "LINE"];
        match prompt_choice("Select messaging platform:", &choices) {
            0 => SetupPlatform::Discord,
            _ => SetupPlatform::Line,
        }
    });

    if platform == SetupPlatform::Discord && (secrets_output.is_some() || webhook_url.is_some()) {
        anyhow::bail!("--secrets-output and --webhook-url are only valid for LINE setup");
    }

    match platform {
        SetupPlatform::Discord => run_discord_setup(output_path),
        SetupPlatform::Line => run_line_setup(output_path, secrets_output, webhook_url),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{self, Receiver};

    fn mock_http_server(
        responses: Vec<(&'static str, &'static str)>,
    ) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            request.extend_from_slice(&buffer[..read]);
                            let request_text = String::from_utf8_lossy(&request);
                            let Some(header_end) = request_text.find("\r\n\r\n") else {
                                continue;
                            };
                            let content_length = request_text[..header_end]
                                .lines()
                                .find_map(|line| {
                                    let (name, value) = line.split_once(':')?;
                                    name.eq_ignore_ascii_case("content-length")
                                        .then(|| value.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if request.len() >= header_end + 4 + content_length {
                                break;
                            }
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) =>
                        {
                            break;
                        }
                        Err(error) => panic!("mock server read failed: {error}"),
                    }
                }
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                let _ = sender.send(String::from_utf8(request).unwrap());
            }
        });
        (format!("http://{address}"), receiver)
    }

    #[test]
    fn parse_csv_trims_and_drops_empty_values() {
        assert_eq!(parse_csv(" U1, U2 ,,"), vec!["U1", "U2"]);
    }

    #[test]
    fn line_client_verifies_token_with_bearer_auth() {
        let (base, requests) = mock_http_server(vec![(
            "200 OK",
            r#"{"userId":"Ubot","displayName":"OpenAB LINE"}"#,
        )]);
        let client = LineClient::with_api_base("line-token", &base).unwrap();
        let bot = client.verify_token().unwrap();
        assert_eq!(bot.user_id, "Ubot");
        assert_eq!(bot.display_name, "OpenAB LINE");
        let request = requests.recv().unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /v2/bot/info "));
        assert!(request.contains("authorization: bearer line-token"));
    }

    #[test]
    fn line_client_rejects_invalid_token() {
        let (base, _) = mock_http_server(vec![("401 Unauthorized", r#"{"message":"invalid"}"#)]);
        let client = LineClient::with_api_base("bad-token", &base).unwrap();
        let error = client.verify_token().unwrap_err();
        assert!(error.to_string().contains("401"));
    }

    #[test]
    fn line_client_sets_and_tests_webhook() {
        let (base, requests) = mock_http_server(vec![
            ("200 OK", "{}"),
            ("200 OK", r#"{"success":true,"reason":"OK","detail":""}"#),
        ]);
        let client = LineClient::with_api_base("line-token", &base).unwrap();
        client
            .set_and_test_webhook("http://127.0.0.1/webhook/line")
            .unwrap();

        let set_request = requests.recv().unwrap();
        assert!(set_request.starts_with("PUT /v2/bot/channel/webhook/endpoint "));
        assert!(set_request.contains(r#"{"endpoint":"http://127.0.0.1/webhook/line"}"#));
        let test_request = requests.recv().unwrap();
        assert!(test_request.starts_with("POST /v2/bot/channel/webhook/test "));
        assert!(test_request.contains(r#"{"endpoint":"http://127.0.0.1/webhook/line"}"#));
    }

    #[test]
    fn line_client_surfaces_webhook_test_reason() {
        let (base, _) = mock_http_server(vec![
            ("200 OK", "{}"),
            (
                "200 OK",
                r#"{"success":false,"reason":"ERROR_STATUS_CODE","detail":"404"}"#,
            ),
        ]);
        let client = LineClient::with_api_base("line-token", &base).unwrap();
        let error = client
            .set_and_test_webhook("http://127.0.0.1/webhook/line")
            .unwrap_err();
        assert!(error.to_string().contains("ERROR_STATUS_CODE: 404"));
    }

    #[test]
    fn line_secret_filename_matches_deployment_target() {
        let config = Path::new("generated/config.toml");
        assert_eq!(
            default_line_secret_path(config, DeploymentTarget::Local),
            PathBuf::from("generated/.env.openab-line")
        );
        assert_eq!(
            default_line_secret_path(config, DeploymentTarget::Kubernetes),
            PathBuf::from("generated/line-credentials.env")
        );
    }

    #[cfg(unix)]
    #[test]
    fn secret_file_is_owner_only_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("line.env");
        write_secret_file(&path, "LINE_CHANNEL_SECRET=secret\n").unwrap();
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
