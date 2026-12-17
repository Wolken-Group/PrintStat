//! Auswertungen fuer die Dashboards, Teil 2: Uebersicht, Geraeteliste, Geraetedetail, Material, Fehler,
//! Zaehlerzuordnung.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, NaiveDate};

use crate::standard::METRIK_NAMEN;
use crate::statistik::*;
use crate::util::{self, cache, Jx, Qs};
use crate::{bail, db, einst, json, prm, Map, R, V};

fn mat_json(l: Option<&Vec<MatEintrag>>) -> V {
    V::Array(
        l.map(|l| l.iter().map(|e| e.json()).collect())
            .unwrap_or_default(),
    )
}

fn papier_json(l: Option<&Vec<PapierEintrag>>) -> V {
    V::Array(
        l.map(|l| l.iter().map(|e| e.json()).collect())
            .unwrap_or_default(),
    )
}

fn md(d: &NaiveDate) -> V {
    V::String(format!("{} 00:00:00", d.format("%Y-%m-%d")))
}

// ---------------------------- Uebersicht ----------------------------
pub fn uebersicht_daten(qs: &Qs) -> R<V> {
    let z = get_zeitraum(qs);
    let ids = filter_ids(qs)?;
    let v = get_verbrauch(z.von, z.bis_exkl, &ids)?;
    let vor = get_verbrauch(z.von - Duration::days(z.tage), z.von, &ids)?;
    let summen = metrik_summen(&metrik_summen_aus_tagen(&v.pro_tag));
    let vorher = metrik_summen(&metrik_summen_aus_tagen(&vor.pro_tag));
    let reihe = new_reihe(&v, z.von, z.bis, &z.raster);
    let wochen = if z.tage <= 92 {
        wochentage(&v, z.von, z.bis)
    } else {
        V::Null
    };
    let dw = druckweg(&v, &z, &ids)?;

    let mut top: Vec<(f64, V)> = Vec::new();
    let mut stand_summe: HashMap<String, f64> = HashMap::new();
    let mut stand_name: HashMap<String, String> = HashMap::new();
    let mut stand_reihenfolge: Vec<String> = Vec::new();
    let (mut z_gesamt, mut z_ok, mut z_fehler, mut z_offline, mut z_inaktiv, mut z_keine) =
        (0, 0, 0, 0, 0, 0);
    let toner = toner_aktuell()?;
    let t_warn = einst::get_int("allgemein.toner_warn", 20);
    let t_krit = einst::get_int("allgemein.toner_kritisch", 10);
    let (mut n_krit, mut n_warn) = (0, 0);
    for g in geraete_basis()? {
        if !in_filter(&ids, g.id) {
            continue;
        }
        let gk = g.id.to_string();
        let st = geraet_status(&g);
        z_gesamt += 1;
        match st {
            "ok" => z_ok += 1,
            "fehler" => z_fehler += 1,
            "offline" => z_offline += 1,
            "keine_daten" => z_keine += 1,
            _ => z_inaktiv += 1,
        }
        if st != "inaktiv" {
            if let Some(tm) = toner_min(toner.get(&gk)) {
                if tm <= t_krit {
                    n_krit += 1;
                } else if tm <= t_warn {
                    n_warn += 1;
                }
            }
        }
        if let Some(pg) = v.pro_geraet.get(&gk) {
            let s = metrik_summen(pg);
            if s.has("gesamt") && s.d("gesamt") > 0.0 {
                let wert = s.d("gesamt");
                let weg = dw.pro_geraet.get(&gk).cloned().unwrap_or(V::Null);
                top.push((wert, json!({"id": g.id, "name": g.name, "standort": g.standort, "raum": g.raum, "wert": util::zahl(wert), "druckweg": weg})));
                let sk = g.standort_nr.clone();
                let nm = if sk.is_empty() {
                    "(ohne Standort)".to_string()
                } else {
                    g.standort.clone()
                };
                if !stand_summe.contains_key(&sk) {
                    stand_reihenfolge.push(sk.clone());
                    stand_summe.insert(sk.clone(), 0.0);
                }
                stand_name.insert(sk.clone(), nm);
                *stand_summe.get_mut(&sk).unwrap() += wert;
            }
        }
    }
    // stabil absteigend sortieren (wie OrderByDescending)
    top.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let top_geraete: Vec<V> = top.into_iter().take(10).map(|x| x.1).collect();
    let mut stl: Vec<(f64, V)> = stand_reihenfolge
        .iter()
        .map(|k| {
            (
                stand_summe[k],
                json!({"name": stand_name[k], "standortNr": k, "wert": util::zahl(stand_summe[k])}),
            )
        })
        .collect();
    stl.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let top_standorte: Vec<V> = stl.into_iter().take(10).map(|x| x.1).collect();

    Ok(json!({
        "zeitraum": zeitraum_json(&z),
        "summen": summen,
        "vorher": vorher,
        "reihe": reihe,
        "druckweg": dw.json,
        "wochentage": wochen,
        "topGeraete": top_geraete,
        "topStandorte": top_standorte,
        "geraete": {"gesamt": z_gesamt, "ok": z_ok, "fehler": z_fehler, "offline": z_offline, "keineDaten": z_keine, "inaktiv": z_inaktiv},
        "toner": {"kritisch": n_krit, "warnung": n_warn},
        "handlung": handlungsbedarf(&ids)?,
        "zuordnungFehlt": !summen.has("gesamt")
    }))
}

// ---------------------------- Detail eines Balkens ----------------------------
/// Die Daten hinter einem Balken der Seitenreihe (ein Tag, eine Woche oder ein Monat).
/// Zeitraum und Filter sind dieselben wie beim Diagramm; `schluessel` ist der Schluessel des Balkens aus `reihe.schluessel`.
/// Verbrauch und Aufteilung nach Druckweg kommen aus denselben (zwischengespeicherten) Berechnungen wie die Reihe, die Zahlen
/// passen deshalb zum Balken. Ergebnis None: einen solchen Balken gibt es im Zeitraum nicht.
pub fn seiten_detail_daten(qs: &Qs) -> R<Option<V>> {
    let z = get_zeitraum(qs);
    let schluessel = qs.s("schluessel");
    let b = match buckets(z.von, z.bis, &z.raster)
        .into_iter()
        .find(|b| b.schluessel == schluessel)
    {
        Some(b) => b,
        None => return Ok(None),
    };
    let erster = match b.tage.first().and_then(|t| parse_tag(t)) {
        Some(d) => d,
        None => return Ok(None),
    };
    let ids = filter_ids(qs)?;
    let v = get_verbrauch(z.von, z.bis_exkl, &ids)?;
    let dw = druckweg(&v, &z, &ids)?;

    // Tage des Balkens: Nummer des ersten Tages ab Beginn des Zeitraums, Anzahl
    let n = b.tage.len();
    let von_nr = (erster - z.von).num_days().max(0) as usize;
    let in_balken = |ti: usize| ti >= von_nr && ti < von_nr + n;
    let metriken: Vec<String> = v.pro_tag.keys().cloned().collect();

    // Aufteilung nach Druckweg je Tag des Balkens (Summe ueber alle Geraete)
    let mut tag_weg = vec![(0.0f64, 0.0f64, 0.0f64); n];
    for liste in dw.pro_geraet_tag.values() {
        for &(ti, s, d, o) in liste {
            if in_balken(ti) {
                let e = &mut tag_weg[ti - von_nr];
                e.0 += s;
                e.1 += d;
                e.2 += o;
            }
        }
    }
    let weg_json = |w: (f64, f64, f64)| json!({"server": runde0(w.0), "direkt": runde0(w.1), "offen": runde0(w.2)});

    // Summe und Tage
    let mut summe: HashMap<String, f64> = metriken.iter().map(|m| (m.clone(), 0.0)).collect();
    let mut tage_json: Vec<V> = Vec::new();
    for (i, t) in b.tage.iter().enumerate() {
        let mut h: HashMap<String, f64> = HashMap::new();
        for m in &metriken {
            let w = get(v.pro_tag.get(m), t);
            h.insert(m.clone(), w);
            add_to(&mut summe, m, w);
        }
        tage_json
            .push(json!({"tag": t, "summen": metrik_summen(&h), "druckweg": weg_json(tag_weg[i])}));
    }
    let weg_summe = tag_weg
        .iter()
        .fold((0.0, 0.0, 0.0), |a, e| (a.0 + e.0, a.1 + e.1, a.2 + e.2));

    // Geraete und Standorte mit Seiten im Balken
    let mut geraete: Vec<(f64, V)> = Vec::new();
    let mut stand_summe: HashMap<String, f64> = HashMap::new();
    let mut stand_name: HashMap<String, String> = HashMap::new();
    for g in geraete_basis()? {
        if !in_filter(&ids, g.id) {
            continue;
        }
        let gk = g.id.to_string();
        let gt = match v.pro_geraet_tag.get(&gk) {
            Some(gt) => gt,
            None => continue,
        };
        let mut h: HashMap<String, f64> = HashMap::new();
        let mut hat = false;
        for m in &metriken {
            let w: f64 = b.tage.iter().map(|t| get(gt.get(m), t)).sum();
            if w > 0.0 {
                hat = true;
            }
            h.insert(m.clone(), w);
        }
        if !hat {
            continue;
        }
        let summen = metrik_summen(&h);
        let wert = if summen.has("gesamt") {
            summen.d("gesamt")
        } else {
            0.0
        };
        let weg = match dw.pro_geraet_tag.get(&gk) {
            Some(liste) => {
                let w = liste
                    .iter()
                    .filter(|e| in_balken(e.0))
                    .fold((0.0, 0.0, 0.0), |a, e| (a.0 + e.1, a.1 + e.2, a.2 + e.3));
                let mut o = weg_json(w);
                o["zugeordnet"] = dw
                    .pro_geraet
                    .get(&gk)
                    .map(|x| x.g("zugeordnet").clone())
                    .unwrap_or(V::Null);
                o
            }
            None => V::Null,
        };
        if wert > 0.0 {
            let sk = g.standort_nr.clone();
            stand_name.insert(
                sk.clone(),
                if sk.is_empty() {
                    "(ohne Standort)".to_string()
                } else {
                    g.standort.clone()
                },
            );
            *stand_summe.entry(sk).or_insert(0.0) += wert;
        }
        geraete.push((
            wert,
            json!({"id": g.id, "name": g.name, "standort": g.standort, "standortNr": g.standort_nr, "raum": g.raum, "modell": g.modell, "summen": summen, "druckweg": weg}),
        ));
    }
    geraete.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut standorte: Vec<(f64, V)> = stand_summe
        .iter()
        .map(|(k, w)| {
            (
                *w,
                json!({"name": stand_name[k], "standortNr": k, "wert": util::zahl(*w)}),
            )
        })
        .collect();
    standorte.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    Ok(Some(json!({
        "zeitraum": zeitraum_json(&z),
        "abschnitt": {
            "schluessel": b.schluessel,
            "raster": z.raster,
            "von": b.tage.first(),
            "bis": b.tage.last(),
            "tage": n
        },
        "summen": metrik_summen(&summe),
        "druckweg": {
            "verfuegbar": dw.json.g("verfuegbar").clone(),
            "erfasstAb": dw.json.g("erfasstAb").clone(),
            "server": runde0(weg_summe.0),
            "direkt": runde0(weg_summe.1),
            "offen": runde0(weg_summe.2)
        },
        "tage": tage_json,
        "standorte": standorte.into_iter().take(20).map(|x| x.1).collect::<Vec<V>>(),
        "geraete": geraete.into_iter().map(|x| x.1).collect::<Vec<V>>()
    })))
}

// ---------------------------- Geraeteliste ----------------------------
pub fn geraete_liste_daten(qs: &Qs) -> R<V> {
    let z = get_zeitraum(qs);
    let ids = filter_ids(qs)?;
    let v = get_verbrauch(z.von, z.bis_exkl, &ids)?;
    let dw = druckweg(&v, &z, &ids)?;
    let toner = toner_aktuell()?;
    let stand = zaehler_aktuell()?;
    let mut liste = Vec::new();
    for g in geraete_basis()? {
        if !in_filter(&ids, g.id) {
            continue;
        }
        let gk = g.id.to_string();
        let mut e = match geraet_kurz(&g) {
            V::Object(o) => o,
            _ => Map::new(),
        };
        e.insert("tonerMin".into(), json!(toner_min(toner.get(&gk))));
        let seiten = match v.pro_geraet.get(&gk) {
            Some(pg) => metrik_summen(pg),
            None => json!({}),
        };
        e.insert("seiten".into(), seiten);
        e.insert(
            "druckweg".into(),
            dw.pro_geraet.get(&gk).cloned().unwrap_or(V::Null),
        );
        let mut zs = V::Null;
        if let Some(sd) = stand.get(&gk) {
            let m = metrik_summen(sd);
            if m.has("gesamt") {
                zs = m.g("gesamt").clone();
            }
        }
        e.insert("zaehlerstand".into(), zs);
        liste.push(V::Object(e));
    }
    Ok(json!({
        "zeitraum": zeitraum_json(&z),
        "geraete": liste,
        "druckweg": {"verfuegbar": dw.json.g("verfuegbar").clone(), "erfasstAb": dw.json.g("erfasstAb").clone()}
    }))
}

// ---------------------------- Geraetedetail ----------------------------
pub fn geraet_detail_daten(id: i64, qs: &Qs) -> R<Option<V>> {
    let g = match find_geraet(id)? {
        Some(g) => g,
        None => return Ok(None),
    };
    let z = get_zeitraum(qs);
    let ids = Some(vec![id]);
    let v = get_verbrauch(z.von, z.bis_exkl, &ids)?;
    let gk = id.to_string();
    let mut kurz = match geraet_kurz(&g) {
        V::Object(o) => o,
        _ => Map::new(),
    };
    kurz.insert("produkt".into(), "".into());

    // Status, Zaehler, Papier der letzten Abfrage
    let mut status = Vec::new();
    let mut zaehler = Vec::new();
    if let Some(aid) = g.abfrage_id {
        for r in db::rows("SELECT funktion, code, statustext FROM geraetestatus WHERE abfrage_id = @a ORDER BY funktion", &prm! {"a" => aid})? {
            status.push(json!({"funktion": util::s(&r[0]), "code": r[1].clone(), "text": util::s(&r[2])}));
        }
        let mut tags: HashMap<String, Vec<V>> = HashMap::new();
        for r in db::rows0("SELECT zaehlertyp_id, metrik FROM stat_zaehler_metrik")? {
            tags.entry(util::l(&r[0]).to_string())
                .or_default()
                .push(V::String(util::s(&r[1])));
        }
        for r in db::rows("SELECT t.zaehlertyp_id, t.kennung, t.name, z.gruppe, z.anzahl FROM zaehler z JOIN zaehler_typ t ON t.zaehlertyp_id = z.zaehlertyp_id WHERE z.abfrage_id = @a ORDER BY z.gruppe, z.pos", &prm! {"a" => aid})? {
            let mt = tags.get(&util::l(&r[0]).to_string()).cloned().unwrap_or_default();
            zaehler.push(json!({"kennung": util::s(&r[1]), "name": util::s(&r[2]), "gruppe": util::s(&r[3]), "anzahl": r[4].clone(), "metriken": mt}));
        }
    }

    let toner_akt = toner_aktuell()?.get(&gk).cloned().unwrap_or_default();
    let papier = papier_aktuell()?.get(&gk).cloned().unwrap_or_default();

    // Tonerverlauf: kleinster Stand je Tag und Farbe
    let p = prm! {"g" => id, "von" => md(&z.von), "bis" => md(&z.bis_exkl)};
    let vrows = db::rows("SELECT to_char(a.abfragezeitpunkt, 'YYYY-MM-DD') AS tag, v.farbe, MIN(v.prozent_rest) AS p FROM abfrage a JOIN verbrauchsmaterial v ON v.abfrage_id = a.abfrage_id WHERE a.geraet_id = @g AND v.art = 'Toner' AND v.prozent_rest IS NOT NULL AND v.prozent_rest >= 0 AND a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis GROUP BY tag, v.farbe ORDER BY tag, v.farbe", &p)?;
    let mut verlauf_tage: Vec<String> = Vec::new();
    let mut tag_idx: HashMap<String, usize> = HashMap::new();
    for r in &vrows {
        let t = util::s(&r[0]);
        if !tag_idx.contains_key(&t) {
            tag_idx.insert(t.clone(), verlauf_tage.len());
            verlauf_tage.push(t);
        }
    }
    let mut serien: Vec<(String, Vec<V>)> = Vec::new();
    for r in &vrows {
        let mut f = util::s(&r[1]);
        if f.is_empty() {
            f = "Toner".into();
        }
        let pos = match serien.iter().position(|s| s.0.eq_ignore_ascii_case(&f)) {
            Some(p) => p,
            None => {
                serien.push((f.clone(), vec![V::Null; verlauf_tage.len()]));
                serien.len() - 1
            }
        };
        serien[pos].1[tag_idx[&util::s(&r[0])]] = json!(util::i(&r[2]));
    }
    let mut serien_o = Map::new();
    for (k, w) in serien {
        serien_o.insert(k, V::Array(w));
    }

    // Fehler im Zeitraum
    let fehler: Vec<V> = db::query("SELECT f.fehlercode, f.meldung, MAX(f.detail) AS detail, MIN(a.abfragezeitpunkt) AS erst, MAX(a.abfragezeitpunkt) AS zuletzt, COUNT(*) AS n FROM abfrage a JOIN fehler f ON f.abfrage_id = a.abfrage_id WHERE a.geraet_id = @g AND a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis GROUP BY f.fehlercode, f.meldung ORDER BY zuletzt DESC LIMIT 200", &p)?.into_iter().map(V::Object).collect();

    Ok(Some(json!({
        "geraet": kurz,
        "zeitraum": zeitraum_json(&z),
        "status": status,
        "zaehler": zaehler,
        "summen": metrik_summen(&metrik_summen_aus_tagen(&v.pro_tag)),
        "reihe": new_reihe(&v, z.von, z.bis, &z.raster),
        "druckweg": druckweg(&v, &z, &ids)?.json,
        "toner": {"aktuell": mat_json(Some(&toner_akt)), "verlauf": {"schluessel": verlauf_tage, "serien": serien_o}},
        "papier": papier_json(Some(&papier)),
        "fehler": fehler
    })))
}

// ---------------------------- Verbrauchsmaterial und Papier ----------------------------
pub fn material_daten(qs: &Qs) -> R<V> {
    let ids = filter_ids(qs)?;
    let toner = toner_aktuell()?;
    let papier = papier_aktuell()?;
    let mut liste = Vec::new();
    for g in geraete_basis()? {
        if !in_filter(&ids, g.id) {
            continue;
        }
        let gk = g.id.to_string();
        let mut e = match geraet_kurz(&g) {
            V::Object(o) => o,
            _ => Map::new(),
        };
        let mat = toner.get(&gk);
        e.insert("material".into(), mat_json(mat));
        e.insert("tonerMin".into(), json!(toner_min(mat)));
        e.insert("papier".into(), papier_json(papier.get(&gk)));
        liste.push(V::Object(e));
    }
    Ok(json!({
        "schwellen": {"warn": einst::get_int("allgemein.toner_warn", 20), "kritisch": einst::get_int("allgemein.toner_kritisch", 10)},
        "geraete": liste
    }))
}

// ---------------------------- Fehler ----------------------------
pub fn fehler_daten(qs: &Qs) -> R<V> {
    let z = get_zeitraum(qs);
    let ids = filter_ids(qs)?;
    let flt = match &ids {
        Some(l) => format!(
            " AND a.geraet_id IN ({})",
            util::id_liste(l.iter().copied())
        ),
        None => String::new(),
    };

    // aktuelle Fehler
    let mut akt = Vec::new();
    let fa = fehler_aktuell()?;
    for g in geraete_basis()? {
        if !in_filter(&ids, g.id) {
            continue;
        }
        if let Some(fl) = fa.get(&g.id.to_string()) {
            for f in fl {
                akt.push(json!({"geraetId": g.id, "geraet": g.name, "standort": g.standort, "raum": g.raum, "code": f.code, "meldung": f.meldung, "detail": f.detail, "zeit": g.zuletzt.map(|t| util::iso_zeit(&t))}));
            }
        }
    }

    // Geraete mit Fehlern je Tag
    let p = prm! {"von" => md(&z.von), "bis" => md(&z.bis_exkl)};
    let trows = db::rows(&format!("SELECT to_char(a.abfragezeitpunkt, 'YYYY-MM-DD') AS tag, COUNT(DISTINCT a.geraet_id) AS n FROM abfrage a WHERE a.fehler_anzahl > 0 AND a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis{} GROUP BY tag ORDER BY tag", flt), &p)?;
    let tag_werte: HashMap<String, i64> = trows
        .iter()
        .map(|r| (util::s(&r[0]), util::l(&r[1])))
        .collect();
    let (mut schl, mut werte) = (Vec::new(), Vec::new());
    for b in buckets(z.von, z.bis, "tag") {
        werte.push(json!(tag_werte.get(&b.schluessel).copied().unwrap_or(0)));
        schl.push(V::String(b.schluessel));
    }

    // haeufige Fehler
    let haeufig: Vec<V> = db::query(&format!("SELECT f.fehlercode AS code, f.meldung AS meldung, COUNT(DISTINCT a.geraet_id) AS geraete, COUNT(*) AS abfragen, MIN(a.abfragezeitpunkt) AS erst, MAX(a.abfragezeitpunkt) AS zuletzt FROM abfrage a JOIN fehler f ON f.abfrage_id = a.abfrage_id WHERE a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis{} GROUP BY f.fehlercode, f.meldung ORDER BY abfragen DESC LIMIT 100", flt), &p)?.into_iter().map(V::Object).collect();

    Ok(json!({
        "zeitraum": zeitraum_json(&z),
        "aktuell": akt,
        "verlauf": {"schluessel": schl, "werte": werte},
        "haeufig": haeufig
    }))
}

// ---------------------------- Zaehlerzuordnung ----------------------------
pub fn zuordnung_daten() -> R<V> {
    let mut tags: HashMap<String, Vec<V>> = HashMap::new();
    for r in db::rows0("SELECT zaehlertyp_id, metrik FROM stat_zaehler_metrik")? {
        tags.entry(util::l(&r[0]).to_string())
            .or_default()
            .push(V::String(util::s(&r[1])));
    }
    // Beispielwerte: groesster aktueller Stand je Zaehlertyp ueber alle Geraete
    let mut beispiel: HashMap<String, f64> = HashMap::new();
    let liste = abfrage_id_liste(&None)?;
    if liste != "-1" {
        for r in db::rows0(&format!("SELECT z.zaehlertyp_id, MAX(z.anzahl) FROM zaehler z WHERE z.abfrage_id IN ({}) GROUP BY z.zaehlertyp_id", liste))? {
            beispiel.insert(util::l(&r[0]).to_string(), util::d(&r[1]));
        }
    }
    let rows = db::rows0("SELECT t.zaehlertyp_id, t.hersteller, t.kennung, t.name, z.automatisch FROM zaehler_typ t LEFT JOIN stat_zaehler_zuordnung z ON z.zaehlertyp_id = t.zaehlertyp_id ORDER BY t.hersteller, t.kennung")?;
    let mut zl = Vec::new();
    for r in rows {
        let k = util::l(&r[0]).to_string();
        let wert = beispiel.get(&k).map(|b| util::zahl(*b)).unwrap_or(V::Null);
        let auto = !r[4].is_null() && util::i(&r[4]) == 1;
        zl.push(json!({"id": util::l(&r[0]), "hersteller": util::s(&r[1]), "kennung": util::s(&r[2]), "name": util::s(&r[3]), "metriken": tags.get(&k).cloned().unwrap_or_default(), "automatisch": auto, "wert": wert}));
    }
    let mn: Vec<V> = METRIK_NAMEN
        .iter()
        .map(|m| json!({"schluessel": m.0, "name": m.1}))
        .collect();
    Ok(json!({"metriken": mn, "zaehler": zl}))
}

/// Speichert die Zuordnung: Liste von { id; metriken = [...] }
pub fn save_zuordnung(eintraege: &V) -> R<usize> {
    let erlaubt: HashSet<String> = metrik_schluessel()
        .iter()
        .map(|s| s.to_lowercase())
        .collect();
    let mut n = 0;
    let liste: Vec<V> = match eintraege {
        V::Array(a) => a.clone(),
        V::Null => vec![],
        x => vec![x.clone()],
    };
    for eo in liste {
        let e = match eo.as_object() {
            Some(e) => e,
            None => bail!("Ungueltige Zaehler-ID."),
        };
        let id: i64 = match util::s(e.g("id")).trim().parse() {
            Ok(i) => i,
            Err(_) => bail!("Ungueltige Zaehler-ID."),
        };
        db::exec(
            "DELETE FROM stat_zaehler_metrik WHERE zaehlertyp_id = @id",
            &prm! {"id" => id},
        )?;
        let ml: Vec<V> = match e.g("metriken") {
            V::Array(a) => a.clone(),
            V::Null => vec![],
            x => vec![x.clone()],
        };
        for m in ml {
            let ms = util::s(&m);
            if !erlaubt.contains(&ms.to_lowercase()) {
                bail!("Unbekannte Kennzahl: {}", ms);
            }
            db::exec("INSERT INTO stat_zaehler_metrik (zaehlertyp_id, metrik) VALUES (@id, @m) ON CONFLICT (zaehlertyp_id, metrik) DO NOTHING", &prm! {"id" => id, "m" => ms})?;
        }
        db::exec("INSERT INTO stat_zaehler_zuordnung (zaehlertyp_id, automatisch) VALUES (@id, 0) ON CONFLICT (zaehlertyp_id) DO UPDATE SET automatisch = 0", &prm! {"id" => id})?;
        n += 1;
    }
    cache::clear();
    Ok(n)
}
