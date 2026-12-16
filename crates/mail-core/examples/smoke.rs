//! Quick connection test without the UI:
//!   set ICLOUD_EMAIL=name@icloud.com
//!   set ICLOUD_APP_PASSWORD=xxxx-xxxx-xxxx-xxxx
//!   cargo run -p mail-core --example smoke
use mail_core::{Account, ImapClient};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let account = Account {
        email: std::env::var("ICLOUD_EMAIL")?,
        display_name: String::new(),
        password: std::env::var("ICLOUD_APP_PASSWORD")?,
        ..Default::default()
    };
    let client = ImapClient::new(account);
    client.check_login().await?;
    println!("Signed in. Folders:");
    for f in client.folders().await? {
        println!("  {:<24} {}", f.name, f.role);
    }
    let page = client.list_messages("INBOX", 0, 10).await?;
    println!("\nInbox has {} messages. Newest 10:", page.total);
    for m in page.messages {
        println!("  {} {:<30} {}", if m.seen { " " } else { "*" }, m.from, m.subject);
    }
    client.logout().await;
    Ok(())
}
