//! Core iCloud Mail logic: IMAP reading, SMTP sending and password storage.
//! Kept free of any UI code so it can be tested on its own.

pub mod account;
pub mod caldav;
pub mod carddav;
pub mod graph;
pub mod ics;
pub mod imap;
pub mod model;
pub mod oauth;
pub mod otp;
pub mod secrets;
pub mod smtp;
pub mod vcard;
pub mod watch;

pub use account::Account;
pub use imap::ImapClient;
pub use model::*;
