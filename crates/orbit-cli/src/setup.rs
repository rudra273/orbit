//! Register Orbit in the user-level MCP configuration of local clients.

use crate::{client::Client, grant::Profile};
use anyhow::{Context, bail, ensure};
use clap::{Args, ValueEnum};
use dialoguer::{Confirm, MultiSelect, theme::ColorfulTheme};
use jsonc_parser::{CollectOptions, ParseOptions, ast::Object, common::Ranged, parse_to_ast, parse_to_serde_value};
use reqwest::{Method, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};
use toml_edit::{DocumentMut, Item, Table, value};

const NAME: &str = "orbit";
const CLAUDE_PORT: u16 = 17641;
const TOKEN_PREVIEW: &str = "<client-token>";

#[derive(Args)]
pub struct Options {
    /// Choose a client. Repeat to choose several without the interactive menu.
    #[arg(long, value_enum)]
    client: Vec<Target>,
    /// Preview the selected files and authentication without making changes.
    #[arg(long)]
    dry_run: bool,
    /// Apply the preview without a confirmation prompt.
    #[arg(long, requires = "client")]
    yes: bool,
    /// Use static grants for Claude Code and Codex as well.
    #[arg(long)]
    static_token: bool,
    /// Install an existing Claude Code grant supplied over a private pipe by Orbit.
    #[arg(long, hide=true,requires_all=["yes","static_token","replace_static"],conflicts_with="dry_run")]
    claude_token_stdin: bool,
    /// Configure Antigravity for browser OAuth, replacing its managed Orbit header if present.
    #[arg(long, conflicts_with = "static_token")]
    antigravity_oauth: bool,
    /// Reconnect a static client after revocation by replacing its managed token.
    #[arg(long)]
    replace_static: bool,
    /// Access profile for static grants.
    #[arg(long, value_enum, default_value_t = Profile::ReadOnly)]
    profile: Profile,
    /// Allow a project in static grants. Repeat for several.
    #[arg(long, conflicts_with = "all_projects")]
    project: Vec<String>,
    /// Allow every project in static grants.
    #[arg(long)]
    all_projects: bool,
    /// Exclude general memory from static grants.
    #[arg(long)]
    no_general: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum Target {
    ClaudeCode,
    Codex,
    ClaudeDesktop,
    Cursor,
    GeminiCli,
    Antigravity,
    OpenCode,
    VsCode,
    CopilotCli,
}

impl Target {
    fn supported(self) -> bool {
        self != Self::ClaudeDesktop || cfg!(any(target_os = "macos", target_os = "windows"))
    }

    fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Cursor => "Cursor",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
            Self::VsCode => "VS Code",
            Self::CopilotCli => "Copilot CLI",
        }
    }

    fn id(self) -> String {
        format!(
            "orbit-setup-{}",
            self.to_possible_value().expect("target value").get_name()
        )
    }

    fn path(self, home: &Path) -> PathBuf {
        match self {
            Self::ClaudeCode => config_root("CLAUDE_CONFIG_DIR", home.to_path_buf()).join(".claude.json"),
            Self::Codex => config_root("CODEX_HOME", home.join(".codex")).join("config.toml"),
            Self::ClaudeDesktop if cfg!(target_os = "windows") => {
                config_root("APPDATA", home.join("AppData/Roaming")).join("Claude/claude_desktop_config.json")
            }
            Self::ClaudeDesktop => home.join("Library/Application Support/Claude/claude_desktop_config.json"),
            Self::Cursor => home.join(".cursor/mcp.json"),
            Self::GeminiCli => config_root("GEMINI_CLI_HOME", home.to_path_buf()).join(".gemini/settings.json"),
            Self::Antigravity => home.join(".gemini/config/mcp_config.json"),
            Self::OpenCode => {
                let dir = config_root("XDG_CONFIG_HOME", home.join(".config")).join("opencode");
                let jsonc = dir.join("opencode.jsonc");
                if jsonc.exists() {
                    jsonc
                } else {
                    dir.join("opencode.json")
                }
            }
            Self::VsCode if cfg!(target_os = "macos") => home.join("Library/Application Support/Code/User/mcp.json"),
            Self::VsCode if cfg!(target_os = "windows") => {
                config_root("APPDATA", home.join("AppData/Roaming")).join("Code/User/mcp.json")
            }
            Self::VsCode => config_root("XDG_CONFIG_HOME", home.join(".config")).join("Code/User/mcp.json"),
            Self::CopilotCli => config_root("COPILOT_HOME", home.join(".copilot")).join("mcp-config.json"),
        }
    }

    fn callbacks(self, force_static: bool) -> Vec<String> {
        if force_static {
            return Vec::new();
        }
        match self {
            Self::ClaudeCode => ["localhost", "127.0.0.1"]
                .map(|host| format!("http://{host}:{CLAUDE_PORT}/callback"))
                .to_vec(),
            Self::Codex => vec!["http://127.0.0.1/callback".into()],
            _ => Vec::new(),
        }
    }

    fn json_section(self) -> &'static str {
        match self {
            Self::VsCode => "servers",
            Self::OpenCode => "mcp",
            _ => "mcpServers",
        }
    }

    fn json_entry(self, endpoint: &str, id: &str, token: Option<&str>) -> anyhow::Result<Value> {
        let header = token.map(|token| json!({ "Authorization": format!("Bearer {token}") }));
        Ok(match self {
            Self::ClaudeCode if token.is_none() => {
                json!({"type":"http", "url":endpoint, "oauth":{"clientId":id, "callbackPort":CLAUDE_PORT}})
            }
            Self::ClaudeCode | Self::VsCode => json!({"type":"http", "url":endpoint, "headers":header}),
            Self::ClaudeDesktop => json!({
                "command": env::current_exe()?.canonicalize()?,
                "args": ["mcp-stdio", "--url", endpoint.trim_end_matches("/mcp")],
                "env": {"ORBIT_MCP_TOKEN": token},
            }),
            Self::Cursor => json!({"url":endpoint, "headers":header}),
            Self::GeminiCli => json!({"httpUrl":endpoint, "headers":header}),
            Self::Antigravity if token.is_none() => json!({"serverUrl":endpoint}),
            Self::Antigravity => json!({"serverUrl":endpoint, "headers":header}),
            Self::OpenCode => json!({"type":"remote", "url":endpoint, "headers":header, "oauth":false, "enabled":true}),
            Self::CopilotCli => json!({"type":"http", "url":endpoint, "headers":header, "tools":["*"]}),
            Self::Codex => unreachable!("Codex uses TOML"),
        })
    }
}

struct Plan {
    target: Target,
    path: PathBuf,
    before: Option<String>,
    callbacks: Vec<String>,
    configured: bool,
    dynamic: bool,
    replace_static: bool,
}

impl Plan {
    fn id(&self) -> String {
        self.target.id()
    }

    fn static_auth(&self) -> bool {
        !self.dynamic && self.callbacks.is_empty()
    }

    fn update(&self, endpoint: &str, token: Option<&str>) -> anyhow::Result<Option<String>> {
        if self.target == Target::Codex {
            return self.update_codex(endpoint, token);
        }

        let text = self.before.as_deref().unwrap_or("{}\n");
        let options = ParseOptions {
            allow_loose_object_property_names: false,
            allow_missing_commas: false,
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            ..ParseOptions::default()
        };
        let parsed = parse_to_ast(text, &CollectOptions::default(), &options)
            .map_err(|_| anyhow::anyhow!("expected a valid JSON or JSONC configuration"))?;
        let root = parsed
            .value
            .as_ref()
            .and_then(|value| value.as_object())
            .context("expected a JSON object")?;
        let section = self.target.json_section();
        let Some(servers) = nested_object(root, section)? else {
            let entry = self.target.json_entry(endpoint, &self.id(), token)?;
            return Ok(Some(insert_json(text, root, section, &json!({ (NAME): entry }))?));
        };
        let v2_servers = if self.target == Target::OpenCode {
            nested_object(servers, "servers")?
        } else {
            None
        };
        let servers = v2_servers.unwrap_or(servers);
        let entry = |token| -> anyhow::Result<Value> {
            let mut entry = self.target.json_entry(endpoint, &self.id(), token)?;
            if v2_servers.is_some() {
                entry.as_object_mut().expect("MCP entry is an object").remove("enabled");
            }
            Ok(entry)
        };

        if let Some(current) = servers.get(NAME) {
            let range = current.value.range();
            let current = parse_to_serde_value(current.value.text(text), &options)
                .map_err(|_| anyhow::anyhow!("expected a valid Orbit entry"))?
                .context("empty Orbit entry")?;
            let bearer = static_bearer(current["headers"]["Authorization"].as_str());
            let desktop = current["env"]["ORBIT_MCP_TOKEN"]
                .as_str()
                .filter(|token| is_static(token));
            let saved = bearer.or(desktop);
            // Replace only an exact Orbit-managed entry at this endpoint. Keep
            // JSONC comments and other servers outside the entry byte-for-byte.
            let switch_to_token = matches!(self.target, Target::Antigravity | Target::ClaudeCode)
                && self.static_auth()
                && self.replace_static;
            if (switch_to_token || (saved.is_some() && (self.dynamic || (self.static_auth() && self.replace_static))))
                && current == entry(saved)?
            {
                let mut updated = text.to_owned();
                updated.replace_range(range.start..range.end, &serde_json::to_string(&entry(token)?)?);
                return Ok(Some(updated));
            }
            if saved.is_some() == self.static_auth() && current == entry(saved)? {
                return Ok(None);
            }
            bail!("an Orbit entry already exists with different settings");
        }

        Ok(Some(insert_json(text, servers, NAME, &entry(token)?)?))
    }

    fn update_codex(&self, endpoint: &str, token: Option<&str>) -> anyhow::Result<Option<String>> {
        let mut document: DocumentMut = self
            .before
            .as_deref()
            .unwrap_or_default()
            .parse()
            .map_err(|_| anyhow::anyhow!("expected a valid Codex TOML configuration"))?;
        let servers = document
            .entry("mcp_servers")
            .or_insert_with(|| Item::Table(Table::new()))
            .as_table_like_mut()
            .context("expected a Codex MCP server table")?;

        if let Some(current) = servers.get(NAME).and_then(Item::as_table_like) {
            let get = |key| current.get(key).and_then(Item::as_str);
            let auth = current.get("oauth").and_then(Item::as_table_like);
            let headers = current.get("http_headers").and_then(Item::as_table_like);
            let existing_token = headers
                .and_then(|table| table.get("Authorization"))
                .and_then(Item::as_str);
            let matching_auth = if self.static_auth() {
                auth.is_none() && static_bearer(existing_token).is_some()
            } else {
                headers.is_none()
                    && get("bearer_token_env_var").is_none()
                    && auth.is_some_and(|auth| {
                        auth.get("client_id").and_then(Item::as_str) == Some(self.id().as_str())
                            && auth.get("callback_url").and_then(Item::as_str) == Some(self.callbacks[0].as_str())
                            && auth.get("client_secret").is_none()
                    })
            };
            if get("url") == Some(endpoint) && current.get("command").is_none() && matching_auth {
                return Ok(None);
            }
            bail!("an Orbit entry already exists with different settings");
        }
        ensure!(
            servers.get(NAME).is_none(),
            "an Orbit entry already exists with different settings"
        );

        let mut entry = Table::new();
        entry["url"] = value(endpoint);
        if let Some(token) = token {
            let mut headers = Table::new();
            headers["Authorization"] = value(format!("Bearer {token}"));
            entry["http_headers"] = Item::Table(headers);
        } else {
            let mut auth = Table::new();
            auth["client_id"] = value(self.id());
            auth["callback_url"] = value(&self.callbacks[0]);
            entry["oauth"] = Item::Table(auth);
        }
        servers.insert(NAME, Item::Table(entry));
        Ok(Some(document.to_string()))
    }

    fn save(&self, content: &str) -> anyhow::Result<()> {
        let parent = self
            .path
            .parent()
            .context("client configuration has no parent directory")?;
        fs::create_dir_all(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(content.as_bytes())?;
        temp.as_file().sync_all()?;
        let _lock = if self.before.is_some() {
            let file = fs::OpenOptions::new().read(true).write(true).open(&self.path)?;
            file.lock()?;
            Some(file)
        } else {
            None
        };
        ensure!(
            read_config(&self.path)? == self.before,
            "configuration changed after preview; run setup again"
        );
        if self.before.is_some() {
            temp.persist(&self.path).map_err(|error| error.error)?;
        } else {
            temp.persist_noclobber(&self.path).map_err(|error| error.error)?;
        }
        Ok(())
    }
}

fn nested_object<'a, 'text>(root: &'a Object<'text>, name: &str) -> anyhow::Result<Option<&'a Object<'text>>> {
    root.get(name)
        .map(|property| {
            property
                .value
                .as_object()
                .with_context(|| format!("expected {name} to be an object"))
        })
        .transpose()
}

fn insert_json(text: &str, object: &Object<'_>, key: &str, value: &Value) -> anyhow::Result<String> {
    let start = object.range.start;
    let line = text[..start].rsplit('\n').next().unwrap_or_default();
    let indent: String = line.chars().take_while(|ch| matches!(ch, ' ' | '\t')).collect();
    let property = serde_json::to_string_pretty(value)?.replace('\n', &format!("\n{indent}  "));
    let comma = if object.properties.is_empty() { "" } else { "," };
    let at = start + 1;
    let end = if text[at..].starts_with('\n') || text[at..].starts_with("\r\n") {
        ""
    } else {
        "\n"
    };
    Ok(format!(
        "{}\n{indent}  \"{key}\": {property}{comma}{end}{}",
        &text[..at],
        &text[at..]
    ))
}

fn config_root(key: &str, default: PathBuf) -> PathBuf {
    env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or(default)
}

fn read_config(path: &Path) -> anyhow::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Ok(_) => bail!("configuration path must be a regular file"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn is_static(token: &str) -> bool {
    token.starts_with("orb_st_")
}

fn static_bearer(header: Option<&str>) -> Option<&str> {
    header?.strip_prefix("Bearer ").filter(|token| is_static(token))
}

fn select() -> anyhow::Result<Vec<Target>> {
    ensure!(
        io::stdin().is_terminal(),
        "choose clients with --client in a non-interactive terminal"
    );
    let targets: Vec<_> = Target::value_variants()
        .iter()
        .copied()
        .filter(|target| target.supported())
        .collect();
    let labels: Vec<_> = targets.iter().map(|target| target.label()).collect();
    let selected = MultiSelect::with_theme(&ColorfulTheme::default())
        .with_prompt("Select clients for Orbit (Space to toggle, Enter to continue)")
        .items(&labels)
        .interact_opt()?
        .unwrap_or_default();
    Ok(selected.into_iter().map(|i| targets[i]).collect())
}

pub(crate) fn endpoint(origin: &str) -> anyhow::Result<String> {
    let url = Url::parse(origin).context("invalid Orbit URL")?;
    ensure!(
        url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "Orbit URL must be an origin without a path or credentials"
    );
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
        "Orbit requires HTTPS outside loopback"
    );
    Ok(format!("{}mcp", url))
}

#[derive(Deserialize)]
struct RegisteredClient {
    client_id: String,
    kind: String,
    redirect_uris: Vec<String>,
}

#[derive(Deserialize)]
struct StaticGrant {
    grant: GrantId,
    resource: String,
    token: String,
}

#[derive(Deserialize)]
struct GrantId {
    id: String,
}

async fn apply(plan: &Plan, client: &Client, endpoint: &str, options: &Options) -> anyhow::Result<()> {
    if plan.dynamic {
        if let Some(content) = plan.update(endpoint, None)? {
            plan.save(&content)?;
        }
        return Ok(());
    }
    if !plan.static_auth() {
        let clients: Vec<RegisteredClient> =
            serde_json::from_value(client.request(Method::GET, "/v1/clients", None).await?)?;
        let id = plan.id();
        if let Some(registered) = clients.iter().find(|registered| registered.client_id == id) {
            ensure!(
                registered.kind == "registered"
                    && plan.callbacks.iter().all(|uri| registered.redirect_uris.contains(uri)),
                "OAuth client {id} is registered with different callbacks"
            );
        } else {
            client
                .call(
                    "/v1/clients",
                    &json!({
                        "client_id": id, "client_name": plan.target.label(), "redirect_uris": plan.callbacks,
                    }),
                )
                .await?;
        }
        if let Some(content) = plan.update(endpoint, None)? {
            plan.save(&content)?;
        }
        return Ok(());
    }

    let projects = if options.all_projects {
        None
    } else {
        Some(&options.project)
    };
    let issued: StaticGrant = serde_json::from_value(
        client
            .call(
                "/v1/grants",
                &json!({
                    "client_id": plan.id(), "client_name": plan.target.label(), "profile": options.profile.as_str(),
                    "projects": projects, "include_general": !options.no_general,
                }),
            )
            .await?,
    )?;
    let result = (|| {
        ensure!(
            issued.resource == endpoint,
            "server issued a grant for a different MCP URL"
        );
        let content = plan
            .update(endpoint, Some(&issued.token))?
            .context("expected a new client entry")?;
        plan.save(&content)
    })();
    if let Err(error) = result {
        let route = format!("/v1/grants/{}", issued.grant.id);
        if let Err(revoke_error) = client.request(Method::DELETE, &route, None).await {
            bail!(
                "{error:#}. Could not revoke grant {}: {revoke_error:#}",
                issued.grant.id
            );
        }
        return Err(error);
    }
    println!("  Grant {}", issued.grant.id);
    Ok(())
}

pub async fn run(origin: &str, owner_key: Option<String>, options: Options) -> anyhow::Result<()> {
    let endpoint = endpoint(origin)?;
    let targets = if options.client.is_empty() {
        select()?
    } else {
        options.client.clone()
    };
    if targets.is_empty() {
        println!("No clients selected.");
        return Ok(());
    }
    let home = env::home_dir().context("could not locate the user's home directory")?;
    let mut plans: Vec<Plan> = Vec::new();
    for target in targets {
        if plans.iter().any(|plan| plan.target == target) {
            continue;
        }
        ensure!(
            target.supported(),
            "Claude Desktop setup is supported on macOS and Windows"
        );
        let path = target.path(&home);
        let before = read_config(&path).with_context(|| format!("read {}", path.display()))?;
        let mut plan = Plan {
            target,
            path,
            before,
            callbacks: target.callbacks(options.static_token),
            configured: false,
            dynamic: target == Target::Antigravity && options.antigravity_oauth,
            replace_static: options.replace_static,
        };
        let token = plan.static_auth().then_some(TOKEN_PREVIEW);
        plan.configured = plan
            .update(&endpoint, token)
            .with_context(|| format!("{} at {}", target.label(), plan.path.display()))?
            .is_none();
        plans.push(plan);
    }
    if options.claude_token_stdin {
        ensure!(
            plans.len() == 1 && plans[0].target == Target::ClaudeCode && !io::stdin().is_terminal(),
            "expected Claude Code setup from Orbit"
        );
        let mut token = String::new();
        io::stdin().read_line(&mut token)?;
        let token = token.trim();
        ensure!(
            token
                .strip_prefix("orb_st_")
                .is_some_and(|v| v.len() == 64 && v.bytes().all(|c| c.is_ascii_hexdigit())),
            "expected scoped token"
        );
        let plan = &plans[0];
        let content = plan.update(&endpoint, Some(token))?.context("no managed entry")?;
        return plan.save(&content);
    }
    println!("Orbit MCP URL {endpoint}");
    for plan in &plans {
        let state = if plan.configured {
            "already configured"
        } else if plan.dynamic {
            "browser OAuth · replaces any saved Orbit header; revoke the old grant separately"
        } else if plan.static_auth() && plan.replace_static {
            "new static grant · replaces any saved Orbit token; revoke the old grant separately"
        } else if plan.static_auth() {
            "static grant"
        } else {
            "OAuth"
        };
        println!("  [x] {} ({state})  {}", plan.target.label(), plan.path.display());
    }
    if plans.iter().any(|plan| plan.static_auth() && !plan.configured) {
        ensure!(
            !options.no_general || options.all_projects || !options.project.is_empty(),
            "select --project or --all-projects when excluding general memory"
        );
        let projects = if options.all_projects {
            "all".into()
        } else if options.project.is_empty() {
            "none".into()
        } else {
            options.project.join(", ")
        };
        println!(
            "Static grants use profile {}, projects {projects}, general memory {}. Each client stores its own token in its configuration file.",
            options.profile.as_str(),
            if options.no_general { "excluded" } else { "included" }
        );
    }
    // Check the preview without a key, including when every client is already configured.
    if options.dry_run {
        return Ok(());
    }
    if !plans.iter().any(|plan| !plan.configured || !plan.static_auth()) {
        return Ok(());
    }
    if !options.yes {
        ensure!(io::stdin().is_terminal(), "use --yes to apply setup non-interactively");
        if !Confirm::new().with_prompt("Apply setup?").default(false).interact()? {
            return Ok(());
        }
    }

    let owner_key = owner_key.context("set ORBIT_TOKEN to register clients and issue grants")?;
    let origin = endpoint.trim_end_matches("/mcp");
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let metadata: Value = http
        .get(format!("{origin}/.well-known/oauth-protected-resource"))
        .send()
        .await
        .context("connect to Orbit")?
        .error_for_status()?
        .json()
        .await?;
    ensure!(
        metadata["resource"].as_str() == Some(&endpoint),
        "use Orbit's configured ORBIT_PUBLIC_URL as --url"
    );
    let client = Client::new(origin.into(), owner_key);
    let mut failed = Vec::new();
    for plan in plans.iter().filter(|plan| !plan.configured || !plan.static_auth()) {
        match apply(plan, &client, &endpoint, &options).await {
            Ok(()) => println!(
                "{} is ready. Restart the client{}.",
                plan.target.label(),
                if plan.static_auth() {
                    ""
                } else {
                    " and sign in to Orbit when prompted"
                }
            ),
            Err(error) => {
                eprintln!("{}: {error:#}", plan.target.label());
                failed.push(plan.target.label());
            }
        }
    }
    ensure!(failed.is_empty(), "setup failed for {}", failed.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENDPOINT: &str = "http://127.0.0.1:8787/mcp";
    const TOKEN: &str = "orb_st_example";

    fn plan(target: Target, content: Option<&str>) -> Plan {
        Plan {
            target,
            path: PathBuf::new(),
            before: content.map(str::to_owned),
            callbacks: target.callbacks(false),
            dynamic: false,
            replace_static: false,
            configured: false,
        }
    }

    #[test]
    fn claude_direct_setup_only_replaces_exact_managed_oauth() {
        let mut p = plan(Target::ClaudeCode, Some(r#"{"mcpServers":{"other":{"enabled":true}}}"#));
        p.before = p.update(ENDPOINT, None).unwrap();
        p.callbacks.clear();
        assert!(p.update(ENDPOINT, Some(TOKEN)).is_err());
        p.replace_static = true;
        assert!(p.update("https://wrong.example/mcp", Some(TOKEN)).is_err());
        let content = p.update(ENDPOINT, Some(TOKEN)).unwrap().unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["mcpServers"]["other"]["enabled"], true);
        assert_eq!(
            value["mcpServers"]["orbit"],
            json!({"type":"http","url":ENDPOINT,"headers":{"Authorization":format!("Bearer {TOKEN}")}})
        );
        p.before = Some(p.before.unwrap().replace("orbit-setup-claude-code", "custom"));
        assert!(p.update(ENDPOINT, Some(TOKEN)).is_err());
    }

    #[test]
    fn antigravity_switches_only_managed_entries_to_browser_auth() {
        let mut p = plan(Target::Antigravity, Some(r#"{"mcpServers":{"other":{}}}"#));
        p.before = p.update(ENDPOINT, Some(TOKEN)).unwrap();
        p.replace_static = true;
        assert!(
            p.update(ENDPOINT, Some("orb_st_new"))
                .unwrap()
                .unwrap()
                .contains("orb_st_new")
        );
        p.dynamic = true;
        assert!(p.update("https://other.example/mcp", None).is_err());
        let changed = p.update(ENDPOINT, None).unwrap().unwrap();
        assert!(!changed.contains(TOKEN));
        assert_eq!(
            serde_json::from_str::<Value>(&changed).unwrap(),
            json!({"mcpServers":{"other":{},"orbit":{"serverUrl":ENDPOINT}}})
        );
        p.before = Some(changed);
        assert!(p.update(ENDPOINT, None).unwrap().is_none());
        p.dynamic = false;
        assert!(p.update(ENDPOINT, Some(TOKEN)).unwrap().unwrap().contains(TOKEN));
    }

    #[test]
    fn configurations_keep_other_servers_and_are_idempotent() {
        for target in Target::value_variants()
            .iter()
            .copied()
            .filter(|target| target.supported())
        {
            let config = if target == Target::Codex {
                "# keep this comment\n[mcp_servers.rea]\ncommand = 'rea'\n".to_string()
            } else {
                format!(
                    "{{ \"{}\": {{ \"rea\": {{\"command\":\"rea\"}} }} }}",
                    target.json_section()
                )
            };
            let mut plan = plan(target, Some(&config));
            let token = plan.static_auth().then_some(TOKEN);
            let written = plan.update(ENDPOINT, token).unwrap().unwrap();

            assert!(written.contains("rea"));
            assert_eq!(written.contains(TOKEN), plan.static_auth());
            if target == Target::Codex {
                assert!(written.contains("# keep this comment"));
                let parsed: DocumentMut = written.parse().unwrap();
                assert_eq!(parsed["mcp_servers"]["orbit"]["url"].as_str(), Some(ENDPOINT));
            } else {
                let parsed: Value = serde_json::from_str(&written).unwrap();
                assert_eq!(parsed[target.json_section()]["rea"]["command"], "rea");
                assert!(parsed[target.json_section()]["orbit"].is_object());
                if target == Target::Antigravity {
                    let orbit = &parsed["mcpServers"]["orbit"];
                    assert_eq!(orbit["serverUrl"], ENDPOINT);
                    assert_eq!(orbit["headers"]["Authorization"], format!("Bearer {TOKEN}"));
                }
            }
            plan.before = Some(written);
            assert!(plan.update(ENDPOINT, token).unwrap().is_none());
            assert!(plan.update("https://example.com/mcp", token).is_err());
        }
    }

    #[test]
    fn jsonc_preserves_comments_and_updates_the_opencode_v2_table() {
        let content =
            "{\n  \"mcp\": {\n    \"servers\": {\n      // Existing server\n      \"rea\": {},\n    },\n  },\n}\n";
        let written = plan(Target::OpenCode, Some(content))
            .update(ENDPOINT, Some(TOKEN))
            .unwrap()
            .unwrap();
        assert!(written.contains("// Existing server"));
        let parsed = parse_to_serde_value(&written, &ParseOptions::default())
            .unwrap()
            .unwrap();
        assert!(parsed["mcp"].get("orbit").is_none());
        assert_eq!(parsed["mcp"]["servers"]["orbit"]["url"], ENDPOINT);
        assert!(parsed["mcp"]["servers"]["orbit"].get("enabled").is_none());
    }

    #[test]
    fn saving_refuses_a_concurrent_config_edit() {
        let dir = tempfile::tempdir().unwrap();
        let mut plan = plan(Target::ClaudeCode, Some("{}"));
        plan.path = dir.path().join("client.json");
        fs::write(&plan.path, "{\"updated\":true}").unwrap();
        let content = plan.update(ENDPOINT, None).unwrap().unwrap();
        assert!(plan.save(&content).is_err());
        assert_eq!(fs::read_to_string(&plan.path).unwrap(), "{\"updated\":true}");
    }

    #[test]
    fn only_https_or_loopback_origins_are_allowed() {
        assert_eq!(endpoint("http://[::1]:8787/").unwrap(), "http://[::1]:8787/mcp");
        assert_eq!(endpoint("https://orbit.example").unwrap(), "https://orbit.example/mcp");
        for url in [
            "http://orbit.example",
            "https://orbit.example/mcp",
            "https://owner@orbit.example",
        ] {
            assert!(endpoint(url).is_err());
        }
    }
}
