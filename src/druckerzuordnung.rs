//! Druckerzuordnung: freigegebene Drucker des Windows-Druckservers den Geraeten der Geraeteliste zuordnen und die letzten
//! Druckauftraege je Geraet liefern.
//!
//! Der Druckdienst nennt in jedem Druckauftrag (stat_druckjob) nur den Namen des Druckers auf dem Druckserver. Welches Geraet
//! dahinter steht, ergibt sich aus dem Anschluss des Druckers: Die Adresse des Anschlusses (Standard-TCP/IP-Port) wird mit
//! der Adresse der Geraete (stat_geraet_quelle.ziel) verglichen. Die Drucker stehen in stat_druckwarteschlange:
//!   zuordnung = auto     das Geraet (quelle_id) wird bei jedem Abgleich ueber die Adresse bestimmt
//!   zuordnung = manuell  das Geraet wurde von Hand gesetzt (quelle_id NULL = bewusst kein Geraet), der Abgleich aendert es nicht
//!
//! Die Drucker liest nur Windows (Registrierung des Druckspoolers). Auf anderen Systemen bleibt die Liste leer; die
//! Zuordnung von Hand und die Auswertung vorhandener Druckauftraege funktionieren trotzdem.

use std::collections::HashMap;
use std::net::ToSocketAddrs;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;

use crate::druckserver::hostname;
#[cfg(windows)]
use crate::druckserver::kurz_text;
use crate::statistik;
use crate::util::{self, cache, log, Jx};
use crate::web::Ctx;
use crate::{bail, db, einst, json, prm, Err, Map, R, V};

#[derive(Clone, Default, Debug)]
pub struct DruckerEintrag {
    pub name: String,
    pub freigabe: String,
    pub port: String,
    pub adresse: String,
    pub treiber: String,
    pub standort: String,
}

#[derive(Default)]
struct AdressTabelle {
    adresse: HashMap<String, i64>,
    kurz: HashMap<String, i64>,
    budget: i32,
}

#[derive(Clone, Default)]
pub struct AbgleichErgebnis {
    pub zeit: Option<NaiveDateTime>,
    pub ok: bool,
    pub meldung: String,
    pub drucker: i64,
    pub zugeordnet: i64,
    pub geaendert: bool,
    pub dauer_s: f64,
}

static DNS: LazyLock<Mutex<HashMap<String, (Instant, Vec<String>)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ABGLEICH: Mutex<Option<AbgleichErgebnis>> = Mutex::new(None);
static ABGLEICH_LAEUFT: Mutex<Option<Instant>> = Mutex::new(None);

// ---------------------------- Adressen vergleichen ----------------------------
pub fn ist_ip_adresse(text: &str) -> bool {
    if util::is_match(text, r"^[0-9]{1,3}(\.[0-9]{1,3}){3}$") {
        return true;
    }
    text.contains(':') && text.parse::<std::net::IpAddr>().is_ok()
}

/// IP-Adressen eines Namens. tabelle.budget begrenzt die Zahl der neuen Abfragen je Abgleich.
fn resolve_name(tabelle: &mut AdressTabelle, name: &str) -> Vec<String> {
    let k = name.to_lowercase();
    if let Some((z, ips)) = DNS.lock().unwrap().get(&k) {
        if z.elapsed().as_secs() < 3600 {
            return ips.clone();
        }
    }
    if tabelle.budget <= 0 {
        return vec![];
    }
    tabelle.budget -= 1;
    // Hoechstens 2 Sekunden warten: ein Name, den der DNS-Server nicht beantwortet, haelt sonst den ganzen Abgleich auf
    let (tx, rx) = std::sync::mpsc::channel();
    let n = name.to_string();
    std::thread::spawn(move || {
        let r: Vec<String> = (n.as_str(), 0u16)
            .to_socket_addrs()
            .map(|a| a.map(|x| x.ip().to_string().to_lowercase()).collect())
            .unwrap_or_default();
        let _ = tx.send(r);
    });
    let ips = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    DNS.lock().unwrap().insert(k, (Instant::now(), ips.clone()));
    ips
}

/// Moegliche Adressen eines Druckers: die Adresse des Anschlusses, eine IP-Adresse im Namen des Anschlusses
/// ("IP_172.16.48.2", "172.16.48.2_1") und der Name des Anschlusses ohne Vorsatz und Zaehler ("kopierer1.example.org")
pub fn adress_kandidaten(adresse: &str, port: &str) -> Vec<String> {
    let mut l: Vec<String> = Vec::new();
    let a = adresse.trim().to_lowercase();
    if !a.is_empty() {
        l.push(a);
    }
    let p = port.trim().to_lowercase();
    if !p.is_empty() {
        if let Some(m) =
            util::rx(r"(?:^|[^0-9.])((?:[0-9]{1,3}\.){3}[0-9]{1,3})(?:$|[^0-9.])").captures(&p)
        {
            let ip = m[1].to_string();
            if !l.contains(&ip) {
                l.push(ip);
            }
        }
        let q = util::ersetze(
            &util::ersetze(&p, "^(ip|tcp|tcpip)[_-]", ""),
            "_[0-9]+$",
            "",
        );
        if !q.is_empty() && util::is_match(&q, "^[a-z0-9][a-z0-9._-]*$") && !l.contains(&q) {
            l.push(q);
        }
    }
    l
}

fn kurz_name(w: &str) -> &str {
    match w.find('.') {
        Some(i) => &w[..i],
        None => w,
    }
}

/// Adressen aller Geraete der Geraeteliste: Adresse (klein) -> quelle_id, dazu der kurze Hostname (ohne Domaene),
/// wenn er eindeutig ist. Hostnamen der Geraete werden zusaetzlich in IP-Adressen aufgeloest.
fn geraete_adress_tabelle() -> R<AdressTabelle> {
    let mut t = AdressTabelle {
        budget: 12,
        ..Default::default()
    };
    let mut namen: Vec<(String, i64)> = Vec::new();
    let rows = db::rows0("SELECT q.quelle_id, q.ziel, g.base_url FROM stat_geraet_quelle q LEFT JOIN geraet g ON g.geraet_id = q.geraet_id ORDER BY q.quelle_id")?;
    for r in rows {
        let id = util::l(&r[0]);
        let mut werte: Vec<String> = Vec::new();
        let ziel = util::s(&r[1]).trim().to_lowercase();
        if !ziel.is_empty() {
            werte.push(ziel);
        }
        if let Some(m) = util::rx("//([^:/]+)").captures(&util::s(&r[2])) {
            let h = m[1].to_lowercase();
            if !werte.contains(&h) {
                werte.push(h);
            }
        }
        for w in werte {
            t.adresse.entry(w.clone()).or_insert(id);
            if ist_ip_adresse(&w) {
                continue;
            }
            let kurz = kurz_name(&w).to_string();
            match t.kurz.get(&kurz).copied() {
                Some(vorh) => {
                    // derselbe kurze Name bei zwei Geraeten: nicht eindeutig, nicht verwenden
                    if vorh != id {
                        t.kurz.insert(kurz, 0);
                    }
                }
                None => {
                    t.kurz.insert(kurz, id);
                }
            }
            namen.push((w, id));
        }
    }
    for (n, id) in namen {
        for ip in resolve_name(&mut t, &n) {
            if !ip.is_empty() {
                t.adresse.entry(ip).or_insert(id);
            }
        }
    }
    Ok(t)
}

/// Geraet (quelle_id) zu einem Drucker oder 0
fn find_geraet(tabelle: &mut AdressTabelle, adresse: &str, port: &str) -> i64 {
    let kand = adress_kandidaten(adresse, port);
    for k in &kand {
        if let Some(v) = tabelle.adresse.get(k) {
            return *v;
        }
    }
    for k in &kand {
        if ist_ip_adresse(k) {
            continue;
        }
        if let Some(v) = tabelle.kurz.get(kurz_name(k)) {
            if *v > 0 {
                return *v;
            }
        }
    }
    // Der Anschluss nennt einen Hostnamen, das Geraet steht mit seiner IP-Adresse in der Liste
    let a = adresse.trim();
    if !a.is_empty() && util::is_match(a, "^[A-Za-z0-9][A-Za-z0-9._-]*$") && !ist_ip_adresse(a) {
        for ip in resolve_name(tabelle, a) {
            if let Some(v) = tabelle.adresse.get(&ip) {
                return *v;
            }
        }
    }
    0
}

// ---------------------------- Windows: freigegebene Drucker lesen ----------------------------
/// Lokale, freigegebene Drucker dieses Rechners mit Anschluss und dessen Adresse. Verbindungen zu Druckern anderer
/// Server (\\server\drucker) zaehlen nicht. Schnelle Variante: Der Druckspooler legt seine Drucker und Anschluesse in der
/// Registrierung ab. Das Lesen dauert Millisekunden.
#[cfg(windows)]
fn drucker_registrierung() -> Result<Vec<DruckerEintrag>, String> {
    use winreg::enums::*;
    use winreg::RegKey;
    let basis = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut ports: HashMap<String, String> = HashMap::new();
    if let Ok(pk) = basis.open_subkey_with_flags(
        r"SYSTEM\CurrentControlSet\Control\Print\Monitors\Standard TCP/IP Port\Ports",
        KEY_READ | KEY_WOW64_64KEY,
    ) {
        for pn in pk.enum_keys().flatten() {
            if let Ok(k) = pk.open_subkey(&pn) {
                // wie HostAddress der WMI-Klasse: der Name, falls der Anschluss ueber einen Namen angelegt wurde, sonst die IP-Adresse
                let mut adr: String = k
                    .get_value::<String, _>("HostName")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if adr.is_empty() {
                    adr = k
                        .get_value::<String, _>("IPAddress")
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                }
                let n = pn.trim().to_lowercase();
                if !n.is_empty() {
                    ports.insert(n, adr);
                }
            }
        }
    }
    let dk = basis
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Control\Print\Printers",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .map_err(|_| "Der Schluessel der Drucker fehlt in der Registrierung.".to_string())?;
    let mut liste = Vec::new();
    for sn in dk.enum_keys().flatten() {
        let k = match dk.open_subkey(&sn) {
            Ok(k) => k,
            Err(_) => continue,
        };
        let attr: u32 = k.get_value("Attributes").unwrap_or(0);
        if attr & 8 == 0 {
            continue; // PRINTER_ATTRIBUTE_SHARED: nicht freigegeben
        }
        let mut name: String = k
            .get_value::<String, _>("Name")
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            name = sn.trim().to_string();
        }
        if name.is_empty() || name.starts_with("\\\\") {
            continue;
        }
        let port_roh: String = k.get_value("Port").unwrap_or_default();
        let port = port_roh.split(',').next().unwrap_or("").trim().to_string();
        let adr = ports.get(&port.to_lowercase()).cloned().unwrap_or_default();
        let g = |n: &str| k.get_value::<String, _>(n).unwrap_or_default();
        liste.push(DruckerEintrag {
            name: kurz_text(&name, 150),
            freigabe: kurz_text(&g("Share Name"), 150),
            port: kurz_text(&port, 150),
            adresse: kurz_text(&adr, 255),
            treiber: kurz_text(&g("Printer Driver"), 200),
            standort: kurz_text(&g("Location"), 255),
        });
    }
    Ok(liste)
}

/// Zweiter Weg ueber WMI (Win32_Printer), falls die Registrierung nicht lesbar ist. Langsamer bei vielen Druckern.
#[cfg(windows)]
fn drucker_wmi() -> Result<Vec<DruckerEintrag>, String> {
    use std::os::windows::process::CommandExt;
    const SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$ports = @{}
try { Get-CimInstance Win32_TCPIPPrinterPort | ForEach-Object { $ports[$_.Name.ToLower()] = [string]$_.HostAddress } } catch {}
$l = @(Get-CimInstance Win32_Printer | Where-Object { $_.Shared } | ForEach-Object {
  $p = ([string]$_.PortName).Split(',')[0].Trim()
  [pscustomobject]@{ name = [string]$_.Name; freigabe = [string]$_.ShareName; port = $p; adresse = [string]$ports[$p.ToLower()]; treiber = [string]$_.DriverName; standort = [string]$_.Location }
})
ConvertTo-Json -InputObject $l -Compress -Depth 3
"#;
    let o = std::process::Command::new(crate::util::systemprogramm("powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            SKRIPT,
        ])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!("Die Drucker dieses Rechners konnten nicht gelesen werden (WMI-Klasse Win32_Printer, Dienst Druckwarteschlange): {}", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let text = String::from_utf8_lossy(&o.stdout)
        .trim()
        .trim_start_matches('\u{feff}')
        .to_string();
    let v: V = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let arr = match v {
        V::Array(a) => a,
        V::Null => vec![],
        x => vec![x],
    };
    Ok(arr
        .iter()
        .filter(|d| !d.s("name").trim().is_empty() && !d.s("name").starts_with("\\\\"))
        .map(|d| DruckerEintrag {
            name: kurz_text(d.s("name").trim(), 150),
            freigabe: kurz_text(&d.s("freigabe"), 150),
            port: kurz_text(&d.s("port"), 150),
            adresse: kurz_text(&d.s("adresse"), 255),
            treiber: kurz_text(&d.s("treiber"), 200),
            standort: kurz_text(&d.s("standort"), 255),
        })
        .collect())
}

#[cfg(windows)]
fn druckserver_drucker() -> Result<Vec<DruckerEintrag>, String> {
    // zuerst die schnelle Variante; nur wenn sie nicht klappt, WMI
    drucker_registrierung().or_else(|_| drucker_wmi())
}

#[cfg(not(windows))]
fn druckserver_drucker() -> Result<Vec<DruckerEintrag>, String> {
    // Ohne Windows-Druckspooler gibt es keine freigegebenen Drucker zum Abgleich.
    Ok(Vec::new())
}

// ---------------------------- Abgleich ----------------------------
/// Kurzform des Zustands von stat_druckwarteschlange (Freigabename und Zuordnung bestimmen die Geraetenamen in den
/// zwischengespeicherten Listen). Der Abgleich leert die Zwischenspeicher nur, wenn sich daran etwas geaendert hat.
fn zustand_signatur() -> R<String> {
    let rows = db::rows0("SELECT warteschlange_id, freigabe, quelle_id, vorhanden, freigegeben FROM stat_druckwarteschlange ORDER BY warteschlange_id")?;
    let mut sb = String::new();
    for r in rows {
        sb.push_str(&format!(
            "{}|{}|{}|{}|{};",
            util::s(&r[0]),
            util::s(&r[1]),
            util::s(&r[2]),
            util::s(&r[3]),
            util::s(&r[4])
        ));
    }
    Ok(sb)
}

/// Drucker mit zuordnung = auto ueber die Adresse einem Geraet zuordnen. nur_id: nur dieser Drucker.
/// Ergebnis: Anzahl der Drucker mit zuordnung = auto, die danach ein Geraet haben.
fn auto_zuordnung(nur_id: i64) -> R<i64> {
    // Zuordnungen zu Geraeten, die es nicht mehr gibt, loesen
    db::exec0("UPDATE stat_druckwarteschlange SET quelle_id = NULL, zuordnung = 'auto' WHERE quelle_id IS NOT NULL AND quelle_id NOT IN (SELECT quelle_id FROM stat_geraet_quelle)")?;
    let mut sql = "SELECT warteschlange_id, port, adresse, quelle_id FROM stat_druckwarteschlange WHERE zuordnung = 'auto'".to_string();
    let mut par = prm!();
    if nur_id > 0 {
        sql.push_str(" AND warteschlange_id = @id");
        par.insert("id".into(), nur_id.into());
    }
    let rows = db::rows(&sql, &par)?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut tab = geraete_adress_tabelle()?;
    let mut n = 0;
    for r in rows {
        let neu = find_geraet(&mut tab, &util::s(&r[2]), &util::s(&r[1]));
        let alt = if r[3].is_null() { 0 } else { util::l(&r[3]) };
        if neu != alt {
            let wert = if neu > 0 { V::from(neu) } else { V::Null };
            db::exec(
                "UPDATE stat_druckwarteschlange SET quelle_id = @q WHERE warteschlange_id = @id",
                &prm! {"q" => wert, "id" => util::l(&r[0])},
            )?;
        }
        if neu > 0 {
            n += 1;
        }
    }
    Ok(n)
}

/// Freigegebene Drucker dieses Rechners lesen, in stat_druckwarteschlange eintragen und zuordnen.
/// voll: auch Drucker aufnehmen, die nur noch aus aelteren Druckauftraegen bekannt sind (sonst nur aus den letzten 3 Tagen).
pub fn sync(voll: bool) -> R<AbgleichErgebnis> {
    let quelle = hostname();
    let jetzt = util::jetzt().with_nanosecond_null();
    let mut res = AbgleichErgebnis {
        zeit: Some(jetzt),
        ok: true,
        ..Default::default()
    };
    let start = Instant::now();
    let vorher = zustand_signatur().unwrap_or_default();

    let liste = match druckserver_drucker() {
        Ok(l) => Some(l),
        Err(m) => {
            res.ok = false;
            res.meldung = m;
            None
        }
    };
    let lese_s = (start.elapsed().as_secs_f64() * 10.0).round() / 10.0;

    let jetzt_s = util::iso_zeit(&jetzt);
    if let Some(liste) = &liste {
        for d in liste {
            db::exec(
                "INSERT INTO stat_druckwarteschlange (quelle, drucker, freigabe, port, adresse, treiber, standort, freigegeben, vorhanden, gesehen) VALUES (@q, @d, @f, @p, @a, @t, @s, 1, 1, @z) ON CONFLICT (quelle, drucker) DO UPDATE SET freigabe = EXCLUDED.freigabe, port = EXCLUDED.port, adresse = EXCLUDED.adresse, treiber = EXCLUDED.treiber, standort = EXCLUDED.standort, freigegeben = 1, vorhanden = 1, gesehen = EXCLUDED.gesehen",
                &prm! {"q" => quelle.clone(), "d" => d.name.clone(), "f" => d.freigabe.clone(), "p" => d.port.clone(), "a" => d.adresse.clone(), "t" => d.treiber.clone(), "s" => d.standort.clone(), "z" => jetzt_s.clone()},
            )?;
        }
        res.drucker = liste.len() as i64;
        // Drucker dieses Rechners, die es nicht mehr gibt oder die nicht mehr freigegeben sind
        db::exec("UPDATE stat_druckwarteschlange SET vorhanden = 0, freigegeben = 0 WHERE quelle = @q AND (vorhanden = 1 OR freigegeben = 1) AND (gesehen IS NULL OR gesehen < @z)", &prm! {"q" => quelle.clone(), "z" => jetzt_s.clone()})?;
    }

    // Drucker, die nur aus Druckauftraegen bekannt sind (inzwischen geloescht, umbenannt oder nicht freigegeben):
    // mit dem Anschluss aus dem Auftrag aufnehmen, damit sich auch ihre Auftraege einem Geraet zuordnen lassen
    let ab = if voll {
        "2000-01-01 00:00:00".to_string()
    } else {
        util::iso_zeit(&(util::jetzt() - chrono::Duration::days(3)))
    };
    db::exec("INSERT INTO stat_druckwarteschlange (quelle, drucker, port, freigegeben, vorhanden) SELECT j.quelle, j.drucker, MAX(j.port), 0, 0 FROM stat_druckjob j LEFT JOIN stat_druckwarteschlange w ON w.quelle = j.quelle AND w.drucker = j.drucker WHERE j.zeit >= @ab AND w.warteschlange_id IS NULL GROUP BY j.quelle, j.drucker ON CONFLICT DO NOTHING", &prm! {"ab" => ab})?;

    // Aufraeumen: nicht mehr vorhandene Drucker ohne Auftraege und ohne Zuordnung von Hand
    db::exec0("DELETE FROM stat_druckwarteschlange WHERE vorhanden = 0 AND zuordnung = 'auto' AND NOT EXISTS (SELECT 1 FROM stat_druckjob j WHERE j.quelle = stat_druckwarteschlange.quelle AND j.drucker = stat_druckwarteschlange.drucker)")?;

    res.zugeordnet = auto_zuordnung(0)?;
    // Der Freigabename ist der Standardname des Geraets: haben sich Freigaben oder Zuordnungen geaendert, die
    // zwischengespeicherten Listen verwerfen
    let nachher = zustand_signatur().unwrap_or_else(|_| "x".into());
    if vorher != nachher {
        res.geaendert = true;
        cache::clear();
    }
    res.dauer_s = (start.elapsed().as_secs_f64() * 10.0).round() / 10.0;
    *ABGLEICH.lock().unwrap() = Some(res.clone());
    if res.dauer_s >= 10.0 {
        log::warn(&format!("Der Abgleich der Drucker dauerte {} s (Drucker lesen: {} s). Dauert das Lesen lange, laeuft der Server vermutlich ohne Zugriff auf die Registrierung des Spoolers und liest per WMI.", res.dauer_s, lese_s));
    }
    Ok(res)
}

trait ZeitNull {
    fn with_nanosecond_null(self) -> Self;
}
impl ZeitNull for NaiveDateTime {
    fn with_nanosecond_null(self) -> Self {
        use chrono::Timelike;
        self.with_nanosecond(0).unwrap_or(self)
    }
}

/// Abgleich nur, wenn der letzte aelter als sekunden ist. Ergebnis: true, wenn abgeglichen wurde.
pub fn update_freigaben(sekunden: i64) -> R<bool> {
    {
        let a = ABGLEICH.lock().unwrap();
        if let Some(a) = a.as_ref() {
            if a.zeit
                .map(|z| (util::jetzt() - z).num_seconds() < sekunden)
                .unwrap_or(false)
            {
                return Ok(false);
            }
        }
        // Laeuft schon ein Abgleich (anderer Arbeiter, Lauf der Druckerfassung), keinen zweiten starten
        let mut l = ABGLEICH_LAEUFT.lock().unwrap();
        if l.map(|s| s.elapsed().as_secs() < 180).unwrap_or(false) {
            return Ok(false);
        }
        *l = Some(Instant::now());
    }
    let r = sync(false);
    *ABGLEICH_LAEUFT.lock().unwrap() = None;
    r.map(|_| true)
}

fn abgleich_status() -> V {
    match ABGLEICH.lock().unwrap().as_ref() {
        None => json!({"zeit": null, "ok": true, "meldung": "", "drucker": 0}),
        Some(a) => {
            json!({"zeit": a.zeit.map(|z| util::iso_zeit(&z)), "ok": a.ok, "meldung": a.meldung, "drucker": a.drucker, "dauerS": a.dauer_s})
        }
    }
}

// ---------------------------- Daten fuer die Oberflaeche ----------------------------
/// Zugeordnete Drucker je Geraet der Geraeteliste: quelle_id (Text) -> Liste. Fuer Einstellungen > Geraete verwalten.
pub fn drucker_je_quelle() -> R<HashMap<String, Vec<V>>> {
    let mut h: HashMap<String, Vec<V>> = HashMap::new();
    for r in db::rows0("SELECT warteschlange_id, quelle_id, drucker, freigabe, vorhanden, zuordnung FROM stat_druckwarteschlange WHERE quelle_id IS NOT NULL ORDER BY drucker")? {
        h.entry(util::l(&r[1]).to_string()).or_default().push(json!({"id": util::l(&r[0]), "name": util::s(&r[2]), "freigabe": util::s(&r[3]), "vorhanden": util::b(&r[4]), "zuordnung": util::s(&r[5])}));
    }
    Ok(h)
}

/// Alle Drucker des Druckservers mit ihrem Geraet, dazu die Geraete zur Auswahl.
/// kurz: ohne die Auftragszahlen der letzten 30 Tage (die Auswertung aller Auftraege ist der aufwendigste Teil).
pub fn zuordnung_daten(kurz: bool) -> R<V> {
    type Stat = HashMap<String, Vec<V>>;
    let stat: Stat = if kurz {
        HashMap::new()
    } else {
        cache::get_r("druck_stat30", 300, || -> R<Stat> {
            let mut hs: Stat = HashMap::new();
            let seit30 = util::heute() - chrono::Duration::days(30);
            for jz in db::rows("SELECT quelle, drucker, COUNT(*), COALESCE(SUM(seiten), 0), MAX(zeit) FROM stat_druckjob WHERE zeit >= @s GROUP BY quelle, drucker", &prm! {"s" => format!("{} 00:00:00", util::tag_text(&seit30))})? {
                hs.insert(format!("{}|{}", util::s(&jz[0]).to_lowercase(), util::s(&jz[1]).to_lowercase()), jz);
            }
            Ok(hs)
        })?
    };

    // Freigabename je Geraet der Geraeteliste (Standardname des Geraets, wie in statistik::geraete_basis_alle)
    let mut frei: HashMap<String, String> = HashMap::new();
    for r in db::rows0("SELECT quelle_id, MIN(freigabe) FROM stat_druckwarteschlange WHERE quelle_id IS NOT NULL AND vorhanden = 1 AND freigegeben = 1 AND freigabe IS NOT NULL AND freigabe <> '' GROUP BY quelle_id")? {
        frei.insert(util::l(&r[0]).to_string(), util::s(&r[1]).trim().to_string());
    }

    let mut geraete: Vec<V> = Vec::new();
    let mut gname: HashMap<String, V> = HashMap::new();
    for r in db::rows0("SELECT q.quelle_id, q.ziel, q.bezeichnung, g.name, sc.name, q.raum, q.geraet_id FROM stat_geraet_quelle q LEFT JOIN geraet g ON g.geraet_id = q.geraet_id LEFT JOIN stat_standort sc ON sc.standort_nr = q.standort_nr ORDER BY q.quelle_id")? {
        let qk = util::l(&r[0]).to_string();
        let mut name = util::s(&r[2]);
        if name.is_empty() {
            if let Some(fn_) = frei.get(&qk) {
                name = fn_.clone();
            }
        }
        if name.is_empty() {
            name = util::s(&r[3]);
        }
        if name.is_empty() {
            name = util::s(&r[1]);
        }
        let anzeige = statistik::geraet_anzeige(&name, &util::s(&r[4]), &util::s(&r[5]));
        let gid = if r[6].is_null() { V::Null } else { V::from(util::l(&r[6])) };
        let e = json!({"id": util::l(&r[0]), "ziel": util::s(&r[1]), "name": name, "anzeige": anzeige, "geraetId": gid});
        gname.insert(qk, e.clone());
        geraete.push(e);
    }

    let mut drucker: Vec<V> = Vec::new();
    let rows = db::rows0("SELECT warteschlange_id, quelle, drucker, freigabe, port, adresse, treiber, standort, freigegeben, vorhanden, quelle_id, zuordnung, gesehen FROM stat_druckwarteschlange ORDER BY vorhanden DESC, drucker")?;
    let (mut n_frei, mut n_zu) = (0, 0);
    for r in rows {
        let qid = if r[10].is_null() {
            None
        } else {
            Some(util::l(&r[10]))
        };
        let (mut g_anzeige, mut g_ziel, mut g_id) = (String::new(), String::new(), V::Null);
        if let Some(q) = qid {
            if let Some(ge) = gname.get(&q.to_string()) {
                g_anzeige = ge.s("anzeige");
                g_ziel = ge.s("ziel");
                g_id = ge.g("geraetId").clone();
            }
        }
        let (mut auftraege, mut seiten, mut letzter) = (V::Null, V::Null, V::Null);
        if !kurz {
            auftraege = json!(0);
            seiten = json!(0);
            if let Some(s) = stat.get(&format!(
                "{}|{}",
                util::s(&r[1]).to_lowercase(),
                util::s(&r[2]).to_lowercase()
            )) {
                auftraege = json!(util::l(&s[2]));
                seiten = json!(util::l(&s[3]));
                letzter = util::iso(&s[4]);
            }
        }
        let ist_frei = util::b(&r[8]);
        if ist_frei {
            n_frei += 1;
            if qid.is_some() {
                n_zu += 1;
            }
        }
        drucker.push(json!({
            "id": util::l(&r[0]), "quelle": util::s(&r[1]), "name": util::s(&r[2]), "freigabe": util::s(&r[3]), "port": util::s(&r[4]), "adresse": util::s(&r[5]),
            "treiber": util::s(&r[6]), "standort": util::s(&r[7]), "freigegeben": ist_frei, "vorhanden": util::b(&r[9]),
            "quelleId": qid, "zuordnung": util::s(&r[11]), "geraet": g_anzeige, "geraetZiel": g_ziel, "geraetId": g_id,
            "auftraege30": auftraege, "seiten30": seiten, "letzterAuftrag": letzter
        }));
    }
    Ok(json!({
        "rechner": hostname(),
        "drucker": drucker,
        "geraete": geraete,
        "freigegeben": n_frei,
        "zugeordnet": n_zu,
        "abgleich": abgleich_status(),
        "erfassung": einst::get_bool("druckserver.aktiv"),
        "statistik": !kurz
    }))
}

/// Zuordnung eines Druckers aendern. b.modus: auto (ueber die Adresse) oder manuell (b.quelleId, leer = kein Geraet)
pub fn save_zuordnung(id: i64, b: Option<&Map<String, V>>, von: &str) -> R<()> {
    let b = match b {
        Some(b) => b,
        None => bail!("Die Anfrage ist leer."),
    };
    let da = db::scalar_l(
        "SELECT COUNT(*) FROM stat_druckwarteschlange WHERE warteschlange_id = @id",
        &prm! {"id" => id},
    )?;
    if da == 0 {
        bail!("Der Drucker wurde nicht gefunden.");
    }
    let modus = b.s("modus").trim().to_lowercase();
    if modus == "auto" {
        db::exec("UPDATE stat_druckwarteschlange SET zuordnung = 'auto', geaendert_von = @v WHERE warteschlange_id = @id", &prm! {"v" => von, "id" => id})?;
        auto_zuordnung(id)?;
        return Ok(());
    }
    if modus != "manuell" {
        bail!("Zuordnung: auto oder manuell.");
    }
    let mut qid = V::Null;
    let roh = if b.has("quelleId") && !b.g("quelleId").is_null() {
        b.s("quelleId").trim().to_string()
    } else {
        String::new()
    };
    if !roh.is_empty() && roh != "0" {
        if !util::is_match(&roh, "^[0-9]{1,9}$") {
            bail!("Das Geraet ist ungueltig.");
        }
        let q: i64 = roh.parse().unwrap_or(0);
        qid = q.into();
        let g = db::scalar_l(
            "SELECT COUNT(*) FROM stat_geraet_quelle WHERE quelle_id = @q",
            &prm! {"q" => q},
        )?;
        if g == 0 {
            bail!("Das Geraet gibt es in der Geraeteliste nicht (mehr).");
        }
    }
    db::exec("UPDATE stat_druckwarteschlange SET quelle_id = @q, zuordnung = 'manuell', geaendert_von = @v WHERE warteschlange_id = @id", &prm! {"q" => qid, "v" => von, "id" => id})?;
    Ok(())
}

/// Die Drucker eines Geraets setzen (Dialog "Geraet bearbeiten"): die genannten Drucker gehoeren danach zu diesem Geraet,
/// bisher zugeordnete, die nicht mehr genannt sind, haben danach bewusst kein Geraet.
pub fn save_fuer_quelle(quelle_id: i64, ids: &V, von: &str) -> R<u64> {
    let g = db::scalar_l(
        "SELECT COUNT(*) FROM stat_geraet_quelle WHERE quelle_id = @q",
        &prm! {"q" => quelle_id},
    )?;
    if g == 0 {
        bail!("Das Geraet gibt es in der Geraeteliste nicht (mehr).");
    }
    let roh: Vec<V> = match ids {
        V::Array(a) => a.iter().filter(|x| !x.is_null()).cloned().collect(),
        V::Null => vec![],
        x => vec![x.clone()],
    };
    if roh.len() > 500 {
        bail!("Zu viele Drucker.");
    }
    for i in &roh {
        if !util::is_match(&util::s(i), "^[0-9]{1,9}$") {
            bail!("Die Liste der Drucker ist ungueltig.");
        }
    }
    let liste = util::id_liste(roh.iter().map(util::l));
    let mut n = db::exec(&format!("UPDATE stat_druckwarteschlange SET quelle_id = @q, zuordnung = 'manuell', geaendert_von = @v WHERE warteschlange_id IN ({}) AND (quelle_id IS NULL OR quelle_id <> @q)", liste), &prm! {"q" => quelle_id, "v" => von})?;
    n += db::exec(&format!("UPDATE stat_druckwarteschlange SET quelle_id = NULL, zuordnung = 'manuell', geaendert_von = @v WHERE quelle_id = @q AND warteschlange_id NOT IN ({})", liste), &prm! {"q" => quelle_id, "v" => von})?;
    Ok(n)
}

/// Letzte Druckauftraege eines Geraets (geraet_id der Statistik) ueber die zugeordneten Drucker des Druckservers.
/// Parameter: max (1 bis 200, Standard 50), von/bis (Zeitraum fuer die Summen)
pub fn geraet_drucke_daten(geraet_id: i64, qs: &util::Qs) -> R<V> {
    let mut max = 50;
    let m = qs.s("max");
    if util::is_match(&m, "^[0-9]{1,3}$") {
        max = m.parse::<i64>().unwrap_or(50).clamp(1, 200);
    }
    let z = statistik::get_zeitraum(qs);

    let mut drucker = Vec::new();
    let mut drucker_ids: Vec<i64> = Vec::new();
    for r in db::rows("SELECT DISTINCT w.warteschlange_id, w.drucker, w.freigabe, w.vorhanden, w.zuordnung FROM stat_druckwarteschlange w JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE q.geraet_id = @g ORDER BY w.drucker", &prm! {"g" => geraet_id})? {
        drucker.push(json!({"id": util::l(&r[0]), "name": util::s(&r[1]), "freigabe": util::s(&r[2]), "vorhanden": util::b(&r[3]), "zuordnung": util::s(&r[4])}));
        drucker_ids.push(util::l(&r[0]));
    }
    let mit_dok = einst::get_bool("druckserver.dokumentnamen");
    let mut res = json!({
        "geraetId": geraet_id,
        "drucker": drucker,
        "auftraege": [],
        "zeitraum": statistik::zeitraum_json(&z),
        "kpi": {"auftraege": 0, "seiten": 0, "benutzer": 0},
        "gesamt": 0,
        "dokumentnamen": mit_dok,
        "erfassung": einst::get_bool("druckserver.aktiv"),
        "aufbewahrung": einst::get_int("druckserver.aufbewahrung_tage", 180)
    });
    if drucker_ids.is_empty() {
        return Ok(res);
    }

    // Die Auftraege haengen ueber Rechner und Druckername an den zugeordneten Druckern
    let idl = util::id_liste(drucker_ids);
    let von = format!(" FROM stat_druckjob j JOIN stat_druckwarteschlange w ON w.quelle = j.quelle AND w.drucker = j.drucker WHERE w.warteschlange_id IN ({})", idl);
    let jr = db::rows0(&format!("SELECT j.job_id, j.zeit, j.benutzer, b.anzeigename, j.client, j.drucker, j.seiten, j.bytes, j.dokument FROM stat_druckjob j JOIN stat_druckwarteschlange w ON w.quelle = j.quelle AND w.drucker = j.drucker LEFT JOIN stat_benutzer b ON b.benutzer = j.benutzer WHERE w.warteschlange_id IN ({}) ORDER BY j.zeit DESC, j.job_id DESC LIMIT {}", idl, max))?;
    let liste: Vec<V> = jr
        .iter()
        .map(|r| json!({"id": util::l(&r[0]), "zeit": util::iso(&r[1]), "benutzer": util::s(&r[2]), "name": util::s(&r[3]), "client": util::s(&r[4]), "drucker": util::s(&r[5]), "seiten": util::l(&r[6]), "bytes": util::l(&r[7]), "dokument": if mit_dok { util::s(&r[8]) } else { String::new() }}))
        .collect();
    res["auftraege"] = liste.into();
    res["gesamt"] = db::scalar_l0(&format!("SELECT COUNT(*){}", von))?.into();
    let k = db::rows(&format!("SELECT COUNT(*), COALESCE(SUM(j.seiten), 0), COUNT(DISTINCT j.benutzer){} AND j.zeit >= @von AND j.zeit < @bis", von), &prm! {"von" => format!("{} 00:00:00", util::tag_text(&z.von)), "bis" => format!("{} 00:00:00", util::tag_text(&z.bis_exkl))})?;
    if let Some(k) = k.first() {
        res["kpi"] = json!({"auftraege": util::l(&k[0]), "seiten": util::l(&k[1]), "benutzer": util::l(&k[2])});
    }
    Ok(res)
}

// ---------------------------- Schnittstelle ----------------------------
// Ergebnis true, wenn die Adresse hier bearbeitet wurde. Alle Adressen sind nur fuer Administratoren.
//   GET  /api/druckserver/drucker                       Drucker des Druckservers mit Zuordnung (gleicht vorher ab, wenn noetig)
//   POST /api/druckserver/drucker/abgleich              Drucker jetzt neu einlesen und zuordnen
//   PUT  /api/druckserver/drucker/<id>                  Zuordnung eines Druckers: { modus: auto | manuell, quelleId }
//   PUT  /api/druckserver/geraetequelle/<id>/drucker    Drucker eines Geraets der Geraeteliste setzen: { ids: [...] }
//   GET  /api/druckserver/geraet/<geraet_id>/drucke     letzte Druckauftraege eines Geraets
pub fn api(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> bool {
    match api_innen(ctx, pfad, methode, benutzer) {
        Ok(b) => b,
        Err(e) => {
            let mut text = e.msg.clone();
            if text.contains("stat_druckwarteschlange") {
                text.push_str(" -- Die Tabelle stat_druckwarteschlange fehlt: Server neu starten (er legt sie mit CREATE-Recht selbst an) oder schema.sql mit einem Administratorkonto einspielen.");
            }
            ctx.send_fehler(500, &text);
            true
        }
    }
}

fn api_innen(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> R<bool> {
    if methode == "GET" && pfad == "/api/druckserver/drucker" {
        // kurz=1: ohne Auftragszahlen (fuer die Seite Geraete verwalten); der Abgleich laeuft hoechstens alle 5 Minuten
        let kurz = ctx.qs.s("kurz") == "1";
        let lief = update_freigaben(300).unwrap_or(false);
        let mut d = zuordnung_daten(kurz)?;
        d["abgeglichen"] = lief.into();
        let geaendert = lief
            && ABGLEICH
                .lock()
                .unwrap()
                .as_ref()
                .map(|a| a.geaendert)
                .unwrap_or(false);
        d["geaendert"] = geaendert.into();
        ctx.send_json(&d);
        return Ok(true);
    }
    if methode == "GET" {
        if let Some(m) = util::rx(r"^/api/druckserver/geraet/(\d{1,18})/drucke$").captures(pfad) {
            let gid: i64 = m[1].parse().unwrap_or(0);
            let _ = update_freigaben(900);
            let qs = ctx.qs.clone();
            ctx.send_json(&geraet_drucke_daten(gid, &qs)?);
            return Ok(true);
        }
    }
    if methode == "POST" && pfad == "/api/druckserver/drucker/abgleich" {
        let r = sync(true)?;
        log::info(&format!("{}: Drucker des Druckservers abgeglichen ({} freigegebene Drucker, {} automatisch zugeordnet{})", benutzer, r.drucker, r.zugeordnet, if r.ok { String::new() } else { format!(", Fehler: {}", r.meldung) }));
        ctx.send_json(&zuordnung_daten(false)?);
        return Ok(true);
    }
    if methode == "PUT" {
        if let Some(m) = util::rx(r"^/api/druckserver/drucker/(\d{1,9})$").captures(pfad) {
            let id: i64 = m[1].parse().unwrap_or(0);
            let b = ctx.lies_json()?;
            if let Err(e) = save_zuordnung(id, b.as_ref(), benutzer) {
                ctx.send_fehler(400, &e.msg);
                return Ok(true);
            }
            cache::clear();
            log::info(&format!(
                "{}: Zuordnung des Druckers {} geaendert ({})",
                benutzer,
                id,
                b.as_ref().map(|b| b.s("modus")).unwrap_or_default()
            ));
            // ohne Auftragszahlen: die Oberflaeche behaelt die bereits geladenen
            ctx.send_json(&zuordnung_daten(true)?);
            return Ok(true);
        }
        if let Some(m) =
            util::rx(r"^/api/druckserver/geraetequelle/(\d{1,9})/drucker$").captures(pfad)
        {
            let id: i64 = m[1].parse().unwrap_or(0);
            let b = match ctx.lies_json()? {
                Some(b) => b,
                None => {
                    ctx.send_fehler(400, "Die Anfrage ist leer.");
                    return Ok(true);
                }
            };
            let n = match save_fuer_quelle(id, b.g("ids"), benutzer) {
                Ok(n) => n,
                Err(e) => {
                    ctx.send_fehler(400, &e.msg);
                    return Ok(true);
                }
            };
            cache::clear();
            log::info(&format!(
                "{}: Drucker des Druckservers fuer Geraet {} gesetzt ({} Aenderungen)",
                benutzer, id, n
            ));
            ctx.send_json(&json!({"ok": true, "geaendert": n}));
            return Ok(true);
        }
    }
    let _ = Err::other("");
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kandidaten() {
        let k = adress_kandidaten("192.0.2.5", "IP_192.0.2.5");
        assert_eq!(k, vec!["192.0.2.5".to_string()]);
        let k = adress_kandidaten("", "kopierer1.example.org_2");
        assert_eq!(k, vec!["kopierer1.example.org".to_string()]);
        let k = adress_kandidaten("", "TCPIP-192.0.2.77_1");
        assert!(k.contains(&"192.0.2.77".to_string()));
    }

    #[test]
    fn ip_erkennen() {
        assert!(ist_ip_adresse("10.1.2.3"));
        assert!(ist_ip_adresse("fe80::1"));
        assert!(!ist_ip_adresse("drucker1"));
    }
}
