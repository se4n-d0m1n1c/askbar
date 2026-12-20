use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const TEMPLATE: &str = r#"# askbar settings. Changes apply on the next question.

active = "default"

[profiles.default]
# "openai" = any OpenAI-compatible API: Ollama, LM Studio, llama.cpp,
#            9router, OpenRouter, LiteLLM, Groq, Gemini, OpenAI ...
# "anthropic" = Claude's native API
kind = "openai"
base_url = "http://localhost:11434/v1"
model = "llama3.2"
api_key = ""
# api_key_env = "OPENROUTER_API_KEY"   # read the key from an env var instead
# max_tokens = 600
# temperature = 0.2

# Examples:
#
# [profiles.9router]
# kind = "openai"
# base_url = "http://localhost:20128/v1"
# model = "<a model id from the 9router dashboard>"
# api_key = "<your 9router key>"
#
# [profiles.claude]
# kind = "anthropic"
# base_url = "https://api.anthropic.com/v1"
# model = "claude-haiku-5-5"
# api_key_env = "ANTHROPIC_API_KEY"
# # or, after `ant auth login`:
# # auth_cmd = "ant auth print-credentials --access-token"
# effort = "low"        # low | medium | high
# thinking = false      # true = slower but more careful

# Optional: override what askbar detects about your system,
# or add notes the model should know.
# [context]
# shell = "fish"
# file_manager = "Nemo"
# notes = "I use Neovim and kitty."
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Openai,
    Anthropic,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub kind: Kind,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    pub api_key_env: Option<String>,
    /// Command that prints a bearer token (e.g. `ant auth print-credentials --access-token`).
    pub auth_cmd: Option<String>,
    pub max_tokens: Option<u32>,
    /// OpenAI-compatible only (the current Claude API version rejects it).
    pub temperature: Option<f32>,
    /// Claude only: "low" (default) | "medium" | "high".
    pub effort: Option<String>,
    /// Claude only: let the model think before answering (slower). Default off.
    #[serde(default)]
    pub thinking: bool,
    /// Extra fields merged into the request body, e.g. `extra = { reasoning = { enabled = false } }`.
    pub extra: Option<toml::Table>,
}

impl Profile {
    pub fn key(&self) -> String {
        if let Some(var) = &self.api_key_env {
            if let Ok(v) = std::env::var(var) {
                return v;
            }
        }
        self.api_key.clone()
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ContextOverride {
    pub distro: Option<String>,
    pub desktop: Option<String>,
    pub shell: Option<String>,
    pub file_manager: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub active: String,
    pub profiles: BTreeMap<String, Profile>,
    #[serde(default)]
    pub context: ContextOverride,
}

impl Config {
    pub fn parse(s: &str) -> Result<Config, String> {
        let c: Config = toml::from_str(s).map_err(|e| e.message().to_string())?;
        if !c.profiles.contains_key(&c.active) {
            return Err(format!("no profile named \"{}\"", c.active));
        }
        Ok(c)
    }

    pub fn profile(&self) -> &Profile {
        &self.profiles[&self.active]
    }
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("askbar").join("config.toml")
}

/// Load the config, writing the template on first run.
pub fn load() -> Result<Config, String> {
    let p = path();
    if !p.exists() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, TEMPLATE);
    }
    let s = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    Config::parse(&s)
}

/// What the model is told about this machine.
#[derive(Debug, Clone)]
pub struct SystemInfo {
    pub distro: String,
    pub desktop: String,
    pub shell: String,
    pub file_manager: String,
}

impl SystemInfo {
    pub fn detect() -> SystemInfo {
        let distro = std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|s| os_release_name(&s))
            .unwrap_or_else(|| "Linux".into());
        let mut desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        desktop = desktop.trim_start_matches("X-").to_string();
        if let Ok(t) = std::env::var("XDG_SESSION_TYPE") {
            desktop = format!("{desktop} ({t})");
        }
        let shell = login_shell().unwrap_or_else(|| std::env::var("SHELL").unwrap_or_default());
        let shell = shell.rsplit('/').next().unwrap_or("").to_string();
        let file_manager = std::process::Command::new("xdg-mime")
            .args(["query", "default", "inode/directory"])
            .output()
            .ok()
            .map(|o| desktop_file_to_name(String::from_utf8_lossy(&o.stdout).trim()))
            .unwrap_or_default();
        SystemInfo { distro, desktop, shell, file_manager }
    }

    pub fn apply(&mut self, o: &ContextOverride) {
        if let Some(v) = &o.distro { self.distro = v.clone(); }
        if let Some(v) = &o.desktop { self.desktop = v.clone(); }
        if let Some(v) = &o.shell { self.shell = v.clone(); }
        if let Some(v) = &o.file_manager { self.file_manager = v.clone(); }
    }
}

fn login_shell() -> Option<String> {
    let user = std::env::var("USER").ok()?;
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd
        .lines()
        .find(|l| l.split(':').next() == Some(user.as_str()))
        .and_then(|l| l.split(':').nth(6))
        .map(str::to_string)
}

pub fn os_release_name(s: &str) -> Option<String> {
    s.lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
}

pub fn desktop_file_to_name(f: &str) -> String {
    let stem = f.trim_end_matches(".desktop");
    let stem = stem.rsplit('.').next().unwrap_or(stem); // org.gnome.Nautilus -> Nautilus
    let mut c = stem.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

pub fn system_prompt(info: &SystemInfo, notes: Option<&str>) -> String {
    let mut s = format!(
        "You are a quick-reference helper on the user's Linux desktop.\n\
         System: {}. Desktop: {}. Shell: {}. File manager: {}.\n\
         Give the shortest correct answer for this exact system.\n\
         - For a command: put it in a ``` code block first, then at most one short line.\n\
         - For GUI tasks: numbered steps for {}, at most 5, menu names in **bold**.\n\
         - Use the system's package manager and the user's shell syntax.\n\
         No greeting, no headings, no closing remarks, no disclaimers.",
        info.distro, info.desktop, info.shell, info.file_manager, info.file_manager
    );
    if let Some(n) = notes {
        s.push_str("\nUser notes: ");
        s.push_str(n);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_parses() {
        let c = Config::parse(TEMPLATE).unwrap();
        assert_eq!(c.profile().kind, Kind::Openai);
    }

    #[test]
    fn unknown_active_profile_is_an_error() {
        let e = Config::parse("active = \"x\"\n[profiles.a]\nkind=\"openai\"\nbase_url=\"u\"\nmodel=\"m\"\n").unwrap_err();
        assert!(e.contains("\"x\""));
    }

    #[test]
    fn key_env_wins_over_inline() {
        unsafe { std::env::set_var("ASKBAR_TEST_KEY", "from-env") };
        let p = Profile {
            kind: Kind::Openai,
            base_url: String::new(),
            model: String::new(),
            api_key: "inline".into(),
            api_key_env: Some("ASKBAR_TEST_KEY".into()),
            auth_cmd: None,
            max_tokens: None,
            temperature: None,
            effort: None,
            thinking: false,
            extra: None,
        };
        assert_eq!(p.key(), "from-env");
    }

    #[test]
    fn names() {
        assert_eq!(desktop_file_to_name("nemo.desktop"), "Nemo");
        assert_eq!(desktop_file_to_name("org.gnome.Nautilus.desktop"), "Nautilus");
        assert_eq!(os_release_name("ID=x\nPRETTY_NAME=\"CachyOS\"\n").as_deref(), Some("CachyOS"));
    }
}
