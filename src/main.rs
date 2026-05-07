use anyhow::{anyhow, Context, Result};
use imap::Session;
use mailparse::{parse_mail, MailHeaderMap};
use native_tls::TlsConnector;
use reqwest::blocking::Client;
use rusqlite::{Connection, params};
use serde_json::json;
use std::env;
use std::net::TcpStream;

#[derive(Debug)]
struct Config {
    imap_host:          String,
    imap_port:          u16,
    imap_user:          String,
    imap_pass:          String,
    imap_mailbox:       String,
    imap_flag:          String,
    imap_all_mailboxes: bool,
    ntfy_endpoint:      String,
    ntfy_bearer:        String,
    ntfy_topic:         String,
    ntfy_priority:      u16,
    db_path:            String,
    output_verbose:     bool,
}

fn load_config() -> Result<Config> {
    fn require(key: &str) -> Result<String> {
        env::var(key)
            .with_context(|| format!("Required environment variable '{key}' is not set"))
    }
    fn optional(key: &str, default: &str) -> String {
        env::var(key).unwrap_or_else(|_| default.to_string())
    }

    let imap_port = optional("IMAP_PORT", "993")
        .parse::<u16>()
        .context("IMAP_PORT must be a valid port number (0–65535)")?;

    let ntfy_priority = optional("NTFY_PRIORITY_INT", "3")
        .parse::<u16>()
        .context("NTFY_PRIORITY_INT must be a valid number (1–5)")?;

    Ok(Config {
        imap_host:          require("IMAP_HOST")?,
        imap_port:          imap_port.min(65535).max(1),
        imap_user:          require("IMAP_USER")?,
        imap_pass:          require("IMAP_PASS")?,
        imap_mailbox:       optional("IMAP_MAILBOX", "INBOX"),
        imap_flag:          require("IMAP_FLAG")?,
        imap_all_mailboxes: env::var("IMAP_ALL_MAILBOXES").is_ok(),
        ntfy_endpoint:      require("NTFY_ENDPOINT")?,
        ntfy_bearer:        require("NTFY_BEARER")?,
        ntfy_topic:         require("NTFY_TOPIC")?,
        ntfy_priority:      ntfy_priority.min(5).max(0),
        db_path:            optional("DB_PATH", "processed_emails.db"),
        output_verbose:     env::var("OUTPUT_VERBOSE").is_ok(),
    })
}


// -- Database

fn open_db(cfg: &Config) -> Result<Connection> {
    let conn = Connection::open(&cfg.db_path)
        .with_context(|| format!("Cannot open database at '{}'", cfg.db_path))?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS processed_emails (
             message_id TEXT PRIMARY KEY,
             processed_at TEXT NOT NULL DEFAULT (datetime('now'))
         );",
    )
    .context("Failed to create 'processed_emails' table")?;

    Ok(conn)
}

fn check_already_processed(conn: &Connection, message_id: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM processed_emails WHERE message_id = ?1",
        params![message_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn mark_processed(conn: &Connection, message_id: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO processed_emails (message_id) VALUES (?1)",
        params![message_id],
    )
    .with_context(|| format!("Failed to insert message_id '{message_id}'"))?;
    Ok(())
}

// -- IMAP

type ImapSession = Session<native_tls::TlsStream<TcpStream>>;

fn connect_imap(cfg: &Config) -> Result<ImapSession> {
    let tls = TlsConnector::builder()
        .build()
        .context("Failed to build TLS connector")?;

    let client = imap::connect(
            (cfg.imap_host.as_str(), cfg.imap_port),
            cfg.imap_host.as_str(),
            &tls
        )
        .with_context(|| format!("Cannot connect to {}:{}", cfg.imap_host, cfg.imap_port))?;

    let session = client
        .login(&cfg.imap_user, &cfg.imap_pass)
        .map_err(|(err, _)| anyhow!("IMAP login failed: {err}"))?;

    Ok(session)
}

// -- POST

fn post_notification(cfg: &Config, subject: &str, sender: &str) -> Result<()> {
    let client = Client::new();
    let body = json!({
        "topic": &cfg.ntfy_topic,
        "title": sender,
        "message": subject,
        "priority": cfg.ntfy_priority,
        "tags": ["incoming_envelope"]
    });

    let response = client
        .post(cfg.ntfy_endpoint.as_str())
        .json(&body)
        .header("Authorization", format!("Bearer {}", cfg.ntfy_bearer))
        .send()
        .with_context(|| format!("POST request to '{}' failed", cfg.ntfy_endpoint))?;

    let status = response.status();
    if status != reqwest::StatusCode::OK {
        return Err(anyhow!(
            "POST returned unexpected status {status} (expected 200). Body: {}",
            response.text().unwrap_or_default()
        ));
    }

    Ok(())
}

// -- Processing

fn process_mailbox(
    cfg: &Config,
    conn: &Connection,
    session: &mut ImapSession,
    mailbox: &str,
) -> Result<()> {
    session
        .select(mailbox)
        .with_context(|| format!("Cannot SELECT mailbox '{mailbox}'"))?;

    let query = format!("UNSEEN KEYWORD {}", cfg.imap_flag);
    let uids = session
        .uid_search(&query)
        .with_context(|| format!("IMAP UID SEARCH failed for flag '{}' in '{mailbox}'", cfg.imap_flag))?;

    if uids.is_empty() {
        if cfg.output_verbose {
            println!("[{mailbox}] No new messages with flag '{}'.", cfg.imap_flag);
        }
        return Ok(());
    }

    println!("[{mailbox}] Found {} new message(s) with flag '{}'.", uids.len(), cfg.imap_flag);

    for uid in &uids {
        let uid_str = uid.to_string();

        let fetch_result = session
            .uid_fetch(&uid_str, "RFC822")
            .with_context(|| format!("Failed to fetch UID {uid} in '{mailbox}'"))?;

        for msg in fetch_result.iter() {
            let raw = match msg.body() {
                Some(b) => b,
                None => {
                    eprintln!("[{mailbox}] UID {uid}: no body returned, skipping.");
                    continue;
                }
            };

            let parsed = parse_mail(raw)
                .with_context(|| format!("[{mailbox}] UID {uid}: failed to parse email"))?;
            let headers = &parsed.headers;

            // Message-ID is the folder-independent deduplication key.
            // For the rare case where a message has no Message-ID, fall back to a
            // location-scoped key; cross-folder dedup won't work for those messages.
            let message_id = headers
                .get_first_value("Message-ID")
                .unwrap_or_else(|| format!("uid:{uid}@{mailbox}"));
            let message_id = message_id.trim().to_string();

            if check_already_processed(conn, &message_id)? {
                println!("[{mailbox}] UID {uid} (Message-ID: {message_id}) already processed, skipping.");
                continue;
            }

            let subject = headers
                .get_first_value("Subject")
                .unwrap_or_default();
            let from = headers
                .get_first_value("From")
                .unwrap_or_default();
            println!(
                "[{mailbox}] Processing UID {uid}\n  Message-ID: {message_id}\n  From:       {from}\n  Subject:    {subject}"
            );

            post_notification(cfg, &subject, &from)
                .with_context(|| format!("[{mailbox}] UID {uid}: POST failed"))?;

            println!("  POST succeeded.");

            mark_processed(conn, &message_id)
                .with_context(|| format!("[{mailbox}] UID {uid}: could not write to database"))?;

            println!("  Marked as processed in database.");
        }
    }

    Ok(())
}

// -- MAIN

fn main() -> Result<()> {
    let cfg = load_config()?;
    if cfg.output_verbose {
        println!("Loaded config: {:?}", cfg);
    }
    let conn = open_db(&cfg)?;

    let mut session = connect_imap(&cfg)?;

    if cfg.imap_all_mailboxes {
        let mailboxes = session
            .list(None, Some("*"))
            .context("Failed to list IMAP mailboxes")?;
        let names: Vec<String> = mailboxes.iter().map(|mb| mb.name().to_string()).collect();

        if cfg.output_verbose {
            println!("Found {} mailbox(es): {:?}", names.len(), names);
        }

        for name in &names {
            if let Err(e) = process_mailbox(&cfg, &conn, &mut session, name) {
                eprintln!("Error processing mailbox '{name}': {e}");
            }
        }
    } else {
        process_mailbox(&cfg, &conn, &mut session, &cfg.imap_mailbox.clone())?;
    }

    session.logout().ok();
    println!("Done.");
    Ok(())
}
