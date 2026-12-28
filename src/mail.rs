//! The one mail a server sends: the code that shows an email address is yours.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::Result;
use crate::crypto::{BASE64, base, random, tls_config};
use crate::proto::hex;

pub struct Mail {
    tls: bool,
    host: String,
    port: u16,
    login: Option<(String, String)>,
    from: String,
}

impl Mail {
    /// `smtps://user:password@host[:465]`, or `smtp://host[:25]` for a mail server on the same machine.
    // ponytail: no STARTTLS (port 587). Every large provider also has 465; add it when someone's doesn't.
    pub fn parse(url: &str, from: &str) -> Result<Mail> {
        let looks = "RIFTDOOR_SMTP looks like smtps://user:password@smtp.example.com:465";
        let (tls, rest) = match url.split_once("://") {
            Some(("smtps", r)) => (true, r),
            Some(("smtp", r)) => (false, r),
            _ => return Err(looks.into()),
        };
        let (login, addr) = rest.rsplit_once('@').map_or((None, rest), |(l, a)| (Some(l), a));
        let login = login.map(|l| l.split_once(':').ok_or(looks)).transpose()?.map(|(u, p)| (u.into(), p.into()));
        if login.is_some() && !tls {
            return Err("RIFTDOOR_SMTP: a password needs smtps://".into());
        }
        let (host, port) = match addr.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| looks)?),
            None => (addr, if tls { 465 } else { 25 }),
        };
        if host.is_empty() || !valid(from) {
            return Err("RIFTDOOR_SMTP needs a host, and RIFTDOOR_MAIL_FROM the address mail comes from".into());
        }
        Ok(Mail { tls, host: host.into(), port, login, from: from.into() })
    }

    /// `date` as mail writes it. Errors never carry the address, so they can be logged.
    pub async fn send(&self, to: &str, date: &str, code: &str) -> Result<()> {
        let send = async {
            let tcp = TcpStream::connect((self.host.as_str(), self.port)).await?;
            if !self.tls {
                return self.talk(tcp, to, date, code).await;
            }
            let name = rustls::pki_types::ServerName::try_from(self.host.clone())?;
            let tls = tokio_rustls::TlsConnector::from(tls_config(false)).connect(name, tcp).await?;
            self.talk(tls, to, date, code).await
        };
        tokio::time::timeout(Duration::from_secs(15), send).await?
    }

    async fn talk(&self, stream: impl AsyncRead + AsyncWrite + Unpin, to: &str, date: &str, code: &str) -> Result<()> {
        let (mut s, from) = (BufReader::new(stream), &self.from);
        let domain = from.rsplit('@').next().unwrap_or_default();
        say(&mut s, "", "220").await?;
        say(&mut s, &format!("EHLO {domain}\r\n"), "250").await?;
        if let Some((user, password)) = &self.login {
            let plain = base(BASE64, format!("\0{user}\0{password}").as_bytes());
            say(&mut s, &format!("AUTH PLAIN {plain}\r\n"), "235").await?;
        }
        say(&mut s, &format!("MAIL FROM:<{from}>\r\n"), "250").await?;
        say(&mut s, &format!("RCPT TO:<{to}>\r\n"), "25").await?;
        say(&mut s, "DATA\r\n", "354").await?;
        let id = hex::encode(&random::<16>());
        let mail = format!(
            "From: Riftdoor <{from}>\r\nTo: <{to}>\r\nSubject: Your Riftdoor code is {code}\r\nDate: {date}\r\n\
             Message-ID: <{id}@{domain}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
             Someone, probably you, is making a Riftdoor account with this email address.\r\n\
             To finish, type this code where you ran riftdoor signup:\r\n\r\n\
             {code}\r\n\r\n\
             It works for 15 minutes. If this wasn't you, ignore this mail and no account\r\nis made. Don't give the code to anyone.\r\n.\r\n"
        );
        say(&mut s, &mail, "250").await?;
        let _ = s.write_all(b"QUIT\r\n").await; // it's sent, whatever they say
        let _ = s.shutdown().await;
        Ok(())
    }
}

/// Sends `text` and waits for the reply that starts with `want`.
async fn say(s: &mut (impl AsyncBufReadExt + AsyncWrite + Unpin), text: &str, want: &str) -> Result<()> {
    s.write_all(text.as_bytes()).await?;
    s.flush().await?;
    let mut reply = String::new();
    while reply.is_empty() || reply.as_bytes().get(3) == Some(&b'-') {
        reply.clear();
        if s.read_line(&mut reply).await? == 0 {
            return Err("the mail server hung up".into());
        }
    }
    if reply.starts_with(want) {
        return Ok(());
    }
    let command = text.split([' ', ':', '\r']).next().unwrap_or_default();
    Err(format!("the mail server answered {command} with {}", reply.get(..3).unwrap_or("nonsense")).into())
}

/// One address, with nothing in it that a mail header or SMTP would read as something else.
pub fn valid(email: &str) -> bool {
    let bad = |c: char| c.is_whitespace() || c.is_control() || "<>()[],;:\\\"".contains(c);
    email.len() <= 254 && !email.contains(bad) && email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_addresses() {
        let m = Mail::parse("smtps://me@a.b:p:@ss@smtp.a.b", "me@a.b").unwrap();
        assert_eq!((m.host.as_str(), m.port, m.login.unwrap()), ("smtp.a.b", 465, ("me@a.b".into(), "p:@ss".into())));
        assert_eq!(Mail::parse("smtp://localhost:2525", "me@a.b").unwrap().port, 2525);
        assert!(Mail::parse("smtp://me:secret@a.b", "me@a.b").is_err(), "a password in the open");
        assert!(Mail::parse("smtps://a.b", "").is_err() && Mail::parse("a.b", "me@a.b").is_err());
        assert!(valid("me+tag@example.com"));
        for bad in ["me", "@a", "me@", "a@b@c", "a@b,c@d", "a@b>\r\nRCPT TO:<c@d", "a\0@b"] {
            assert!(!valid(bad), "{bad:?}");
        }
    }
}
