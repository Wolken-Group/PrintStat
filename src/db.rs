//! Datenbankzugriff (PostgreSQL, direkt). Jeder Arbeitsfaden hat eine eigene, dauerhaft offene Verbindung,
//! die bei Bedarf neu aufgebaut wird. Parameter stehen wie bisher als `@name` im SQL und kommen aus einem JSON-Objekt.

use std::cell::RefCell;
use std::error::Error as StdError;
use std::sync::{Arc, LazyLock};

use chrono::{NaiveDate, NaiveDateTime};
use postgres::types::{to_sql_checked, IsNull, ToSql, Type};
use postgres::{Client, Config, NoTls};
use regex::Regex;
use rust_decimal::Decimal;

use crate::cfg::CFG;
use crate::util::{self, Jx};
use crate::{Err, Map, R, V};

pub const SSL_MODI: [&str; 6] = [
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    "verify-full",
];

thread_local! {
    static CONN: RefCell<Option<Client>> = const { RefCell::new(None) };
    static TX: RefCell<bool> = const { RefCell::new(false) };
}

static PARAM_RX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@(\w+)").unwrap());

// ---------------- TLS ----------------

#[derive(Debug)]
struct KeineBeweise(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for KeineBeweise {
    fn verify_server_cert(
        &self,
        _e: &rustls::pki_types::CertificateDer<'_>,
        _i: &[rustls::pki_types::CertificateDer<'_>],
        _n: &rustls::pki_types::ServerName<'_>,
        _o: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[allow(deprecated)]
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    match rustls::crypto::CryptoProvider::get_default() {
        Some(p) => p.clone(),
        None => {
            let p = Arc::new(rustls::crypto::ring::default_provider());
            let _ = rustls::crypto::CryptoProvider::install_default(
                rustls::crypto::ring::default_provider(),
            );
            p
        }
    }
}

fn tls_config(pruefen: bool) -> rustls::ClientConfig {
    let prov = crypto_provider();
    if pruefen {
        let mut roots = rustls::RootCertStore::empty();
        let res = rustls_native_certs::load_native_certs();
        for c in res.certs {
            let _ = roots.add(c);
        }
        rustls::ClientConfig::builder_with_provider(prov)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth()
    } else {
        rustls::ClientConfig::builder_with_provider(prov.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(KeineBeweise(prov)))
            .with_no_client_auth()
    }
}

pub fn verbinden_mit(
    server: &str,
    port: u16,
    database: &str,
    benutzer: &str,
    kennwort: &str,
    sslmode: &str,
) -> R<Client> {
    let mut cfg = Config::new();
    cfg.host(server)
        .port(port)
        .dbname(database)
        .user(benutzer)
        .password(kennwort);
    cfg.connect_timeout(std::time::Duration::from_secs(15));
    cfg.application_name("PrintStat");
    let c = match sslmode {
        "disable" => cfg
            .ssl_mode(postgres::config::SslMode::Disable)
            .connect(NoTls)?,
        "verify-ca" | "verify-full" => {
            let t = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config(true));
            cfg.ssl_mode(postgres::config::SslMode::Require)
                .connect(t)?
        }
        "require" => {
            let t = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config(false));
            cfg.ssl_mode(postgres::config::SslMode::Require)
                .connect(t)?
        }
        _ => {
            // prefer und allow: verschluesseln, wenn der Server es kann, sonst unverschluesselt
            let t = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config(false));
            cfg.ssl_mode(postgres::config::SslMode::Prefer).connect(t)?
        }
    };
    Ok(c)
}

fn neue_verbindung() -> R<Client> {
    let v = CFG.verbindung();
    if v.server.is_empty() {
        return Err(Err::other("Es ist kein Datenbankserver eingestellt."));
    }
    let mut c = verbinden_mit(
        &v.server,
        v.port,
        &v.database,
        &v.benutzer,
        &v.kennwort,
        &v.sslmode,
    )?;
    let _ = c.batch_execute("SET statement_timeout = 180000; SET client_encoding = 'UTF8'");
    Ok(c)
}

pub fn close() {
    TX.with(|t| *t.borrow_mut() = false);
    CONN.with(|c| *c.borrow_mut() = None);
}

pub fn begin() -> R<()> {
    if TX.with(|t| *t.borrow()) {
        return Err(Err::other("Es laeuft schon eine Transaktion."));
    }
    with_conn(|c| c.batch_execute("BEGIN").map_err(Err::from))?;
    TX.with(|t| *t.borrow_mut() = true);
    Ok(())
}

pub fn commit() -> R<()> {
    if TX.with(|t| std::mem::replace(&mut *t.borrow_mut(), false)) {
        with_conn(|c| c.batch_execute("COMMIT").map_err(Err::from))?;
    }
    Ok(())
}

pub fn rollback() {
    if TX.with(|t| std::mem::replace(&mut *t.borrow_mut(), false)) {
        let _ = with_conn(|c| c.batch_execute("ROLLBACK").map_err(Err::from));
    }
}

fn with_conn<T>(f: impl FnOnce(&mut Client) -> R<T>) -> R<T> {
    CONN.with(|cell| {
        let mut b = cell.borrow_mut();
        let vorhanden = match b.as_mut() {
            Some(c) => !c.is_closed(),
            None => false,
        };
        if !vorhanden {
            *b = Some(neue_verbindung()?);
        }
        f(b.as_mut().unwrap())
    })
}

// ---------------- Parameter ----------------

/// Wert als Parameter: der Server bestimmt den Typ, der Wert wird passend umgewandelt.
#[derive(Debug)]
struct Param(V);

fn zeit_aus(v: &V) -> Option<NaiveDateTime> {
    util::zeit(v)
}

impl ToSql for Param {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut postgres::types::private::BytesMut,
    ) -> Result<IsNull, Box<dyn StdError + Sync + Send>> {
        let v = &self.0;
        match v {
            V::Null => return Ok(IsNull::Yes),
            V::String(t) if t.is_empty() => return Ok(IsNull::Yes),
            _ => {}
        }
        match *ty {
            Type::BOOL => util::b(v).to_sql(ty, out),
            Type::INT2 => (util::l(v) as i16).to_sql(ty, out),
            Type::INT4 => (util::l(v) as i32).to_sql(ty, out),
            Type::INT8 => util::l(v).to_sql(ty, out),
            Type::FLOAT4 => (util::d(v) as f32).to_sql(ty, out),
            Type::FLOAT8 => util::d(v).to_sql(ty, out),
            Type::NUMERIC => {
                let t = util::s(v).trim().replace(',', ".");
                let dec: Decimal = t.parse().map_err(|_| format!("Ungueltige Zahl: {}", t))?;
                dec.to_sql(ty, out)
            }
            Type::TIMESTAMP => {
                let z = zeit_aus(v).ok_or_else(|| format!("Ungueltige Zeit: {}", util::s(v)))?;
                z.to_sql(ty, out)
            }
            Type::TIMESTAMPTZ => {
                let z = zeit_aus(v).ok_or_else(|| format!("Ungueltige Zeit: {}", util::s(v)))?;
                let lz = z
                    .and_local_timezone(chrono::Local)
                    .earliest()
                    .ok_or("Ungueltige Zeit")?;
                lz.to_sql(ty, out)
            }
            Type::DATE => {
                let z = zeit_aus(v).ok_or_else(|| format!("Ungueltiges Datum: {}", util::s(v)))?;
                z.date().to_sql(ty, out)
            }
            Type::BYTEA => Err("Binaerwerte werden nicht unterstuetzt.".into()),
            _ => util::s(v).to_sql(&Type::TEXT, out),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

fn zelle(row: &postgres::Row, k: usize) -> V {
    let ty = row.columns()[k].type_().clone();
    match ty {
        Type::BOOL => row
            .try_get::<_, Option<bool>>(k)
            .ok()
            .flatten()
            .map(V::Bool)
            .unwrap_or(V::Null),
        Type::INT2 => row
            .try_get::<_, Option<i16>>(k)
            .ok()
            .flatten()
            .map(|x| V::from(x as i64))
            .unwrap_or(V::Null),
        Type::INT4 => row
            .try_get::<_, Option<i32>>(k)
            .ok()
            .flatten()
            .map(|x| V::from(x as i64))
            .unwrap_or(V::Null),
        Type::INT8 => row
            .try_get::<_, Option<i64>>(k)
            .ok()
            .flatten()
            .map(V::from)
            .unwrap_or(V::Null),
        Type::OID => row
            .try_get::<_, Option<u32>>(k)
            .ok()
            .flatten()
            .map(|x| V::from(x as i64))
            .unwrap_or(V::Null),
        Type::FLOAT4 => row
            .try_get::<_, Option<f32>>(k)
            .ok()
            .flatten()
            .map(|x| util::zahl(x as f64))
            .unwrap_or(V::Null),
        Type::FLOAT8 => row
            .try_get::<_, Option<f64>>(k)
            .ok()
            .flatten()
            .map(util::zahl)
            .unwrap_or(V::Null),
        Type::NUMERIC => row
            .try_get::<_, Option<Decimal>>(k)
            .ok()
            .flatten()
            .map(|d| {
                if d.scale() == 0 {
                    if let Ok(i) = i64::try_from(d) {
                        return V::from(i);
                    }
                }
                use rust_decimal::prelude::ToPrimitive;
                util::zahl(d.to_f64().unwrap_or(0.0))
            })
            .unwrap_or(V::Null),
        Type::TIMESTAMP => row
            .try_get::<_, Option<NaiveDateTime>>(k)
            .ok()
            .flatten()
            .map(|x| V::String(util::iso_zeit(&x)))
            .unwrap_or(V::Null),
        Type::TIMESTAMPTZ => row
            .try_get::<_, Option<chrono::DateTime<chrono::Local>>>(k)
            .ok()
            .flatten()
            .map(|x| V::String(util::iso_zeit(&x.naive_local())))
            .unwrap_or(V::Null),
        Type::DATE => row
            .try_get::<_, Option<NaiveDate>>(k)
            .ok()
            .flatten()
            .map(|x| V::String(x.format("%Y-%m-%d").to_string()))
            .unwrap_or(V::Null),
        Type::BYTEA => V::Null,
        _ => row
            .try_get::<_, Option<String>>(k)
            .ok()
            .flatten()
            .map(V::String)
            .unwrap_or(V::Null),
    }
}

fn verbindungsfehler(e: &Err, c_offen: bool) -> bool {
    if !c_offen {
        return true;
    }
    util::is_match(&e.msg, "08S01|08003|08006|57P01|57P02|57P03|server closed the connection|terminating connection|no connection to the server|could not receive data|could not send data|connection reset|broken pipe|unexpected EOF|connection closed|Connection refused")
}

enum Modus {
    Rows,
    Exec,
}

enum Ergebnis {
    Rows(Vec<Vec<V>>, Vec<String>),
    Exec(u64),
}

fn run(sql: &str, p: &Map<String, V>, modus: Modus) -> R<Ergebnis> {
    let t = std::time::Instant::now();
    let r = run_roh(sql, p, modus);
    crate::zeit::sql(sql, t.elapsed());
    r
}

fn run_roh(sql: &str, p: &Map<String, V>, modus: Modus) -> R<Ergebnis> {
    let mut versuch = 0;
    loop {
        versuch += 1;
        let in_tx = TX.with(|t| *t.borrow());
        let namen: Vec<String> = PARAM_RX
            .captures_iter(sql)
            .map(|c| c[1].to_string())
            .collect();
        let mut index: Vec<String> = Vec::new();
        for n in &namen {
            if !index.contains(n) {
                index.push(n.clone());
            }
        }
        let mut werte: Vec<Param> = Vec::new();
        for n in &index {
            if !p.has(n) {
                return Err(Err::other(format!("SQL-Parameter '{}' fehlt.", n)));
            }
            werte.push(Param(p.g(n).clone()));
        }
        let text = PARAM_RX.replace_all(sql, |c: &regex::Captures| {
            let n = &c[1];
            format!("${}", index.iter().position(|x| x == n).unwrap() + 1)
        });
        let refs: Vec<&(dyn ToSql + Sync)> =
            werte.iter().map(|x| x as &(dyn ToSql + Sync)).collect();
        let res = with_conn(|c| -> R<Ergebnis> {
            match modus {
                Modus::Exec => {
                    if refs.is_empty() && !text.contains('$') {
                        // Anweisungen ohne Parameter: einfaches Protokoll (erlaubt auch mehrere Anweisungen und DDL)
                        let msgs = c.simple_query(&text)?;
                        let mut n = 0u64;
                        for m in msgs {
                            if let postgres::SimpleQueryMessage::CommandComplete(x) = m {
                                n = x;
                            }
                        }
                        Ok(Ergebnis::Exec(n))
                    } else {
                        Ok(Ergebnis::Exec(c.execute(text.as_ref() as &str, &refs)?))
                    }
                }
                Modus::Rows => {
                    let rows = c.query(text.as_ref() as &str, &refs)?;
                    let namen: Vec<String> = match rows.first() {
                        Some(r) => r.columns().iter().map(|x| x.name().to_string()).collect(),
                        None => Vec::new(),
                    };
                    let mut res = Vec::with_capacity(rows.len());
                    for r in &rows {
                        let n = r.columns().len();
                        res.push((0..n).map(|k| zelle(r, k)).collect::<Vec<V>>());
                    }
                    Ok(Ergebnis::Rows(res, namen))
                }
            }
        });
        match res {
            Ok(x) => return Ok(x),
            Err(e) => {
                let offen =
                    CONN.with(|c| c.borrow().as_ref().map(|x| !x.is_closed()).unwrap_or(false));
                if versuch < 2 && !in_tx && verbindungsfehler(&e, offen) {
                    close();
                    continue;
                }
                if in_tx {
                    // Fehler in einer Transaktion: sie ist abzubrechen; die Verbindung bleibt
                }
                return Err(e);
            }
        }
    }
}

/// Zeilen als Objekte (Datum und Zeit als Text).
pub fn query(sql: &str, p: &Map<String, V>) -> R<Vec<Map<String, V>>> {
    // Spaltennamen brauchen auch eine leere Ergebnismenge nicht; ohne Zeilen gibt es nichts zu benennen.
    match run(sql, p, Modus::Rows)? {
        Ergebnis::Rows(zeilen, namen) => Ok(zeilen
            .into_iter()
            .map(|z| {
                let mut o = Map::new();
                for (k, v) in z.into_iter().enumerate() {
                    o.insert(namen[k].clone(), v);
                }
                o
            })
            .collect()),
        _ => Ok(Vec::new()),
    }
}

/// Rohwerte je Zeile (NULL als `V::Null`).
pub fn rows(sql: &str, p: &Map<String, V>) -> R<Vec<Vec<V>>> {
    match run(sql, p, Modus::Rows)? {
        Ergebnis::Rows(z, _) => Ok(z),
        _ => Ok(Vec::new()),
    }
}

pub fn scalar(sql: &str, p: &Map<String, V>) -> R<V> {
    match run(sql, p, Modus::Rows)? {
        Ergebnis::Rows(z, _) => Ok(z
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next())
            .unwrap_or(V::Null)),
        _ => Ok(V::Null),
    }
}

pub fn exec(sql: &str, p: &Map<String, V>) -> R<u64> {
    match run(sql, p, Modus::Exec)? {
        Ergebnis::Exec(n) => Ok(n),
        _ => Ok(0),
    }
}

pub fn scalar_l(sql: &str, p: &Map<String, V>) -> R<i64> {
    Ok(util::l(&scalar(sql, p)?))
}

pub fn scalar_s(sql: &str, p: &Map<String, V>) -> R<String> {
    Ok(util::s(&scalar(sql, p)?))
}

/// Kurzformen ohne Parameter.
pub fn rows0(sql: &str) -> R<Vec<Vec<V>>> {
    rows(sql, &Map::new())
}
pub fn exec0(sql: &str) -> R<u64> {
    exec(sql, &Map::new())
}
pub fn scalar_l0(sql: &str) -> R<i64> {
    scalar_l(sql, &Map::new())
}
pub fn query0(sql: &str) -> R<Vec<Map<String, V>>> {
    query(sql, &Map::new())
}
