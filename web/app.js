/* Copyright (c) 2026 Phillip Steffenhagen / bit-Systemberatung. */
/* PrintStat - Oberflaeche: Routen, Filter, Seiten, Einstellungen, Berichte. Alle Texte aus Daten gehen per textContent ins DOM. */
(function () {
  'use strict';

  var H = DSC.h, fmt = DSC.fmt, Tip = DSC.Tip;
  var MN = { gesamt: 'Gesamt', farbe: 'Farbe', sw: 'Schwarzweiß', kopie: 'Kopie', druck: 'Druck', scan: 'Scan/Senden', fax: 'Fax' };
  var MFARBE = { gesamt: 'var(--s1)', farbe: 'var(--s2)', sw: 'var(--s3)', kopie: 'var(--s4)', druck: 'var(--s5)', scan: 'var(--s6)', fax: 'var(--s7)' };
  var STATUS = { ok: 'In Ordnung', fehler: 'Fehler', keine_daten: 'Keine Daten', offline: 'Nicht erreichbar', inaktiv: 'Inaktiv' };
  var STUFE = { kritisch: 'Kritisch', warnung: 'Warnung' };
  // Druckweg: über den Windows-Druckserver gedruckt oder direkt am Gerät ausgegeben (Kopien, Drucke am Druckserver vorbei).
  // "offen" sind Seiten an Tagen, für die noch keine Druckaufträge erfasst sind.
  var WEG = [
    { k: 'server', name: 'Über den Druckserver', kurz: 'Druckserver', farbe: 'var(--s1)', hilfe: 'Druckaufträge der Benutzer über die freigegebenen Drucker des Windows-Druckservers' },
    { k: 'direkt', name: 'Direkt am Gerät', kurz: 'Direkt am Gerät', farbe: 'var(--s4)', hilfe: 'Kopien und Drucke, die nicht über den Druckserver laufen (USB-Stick, Direktdruck, Faxausdruck)' },
    { k: 'offen', name: 'Ohne Aufteilung', kurz: 'Ohne Aufteilung', farbe: 'var(--muted)', hilfe: 'Seiten an Tagen vor Beginn der Erfassung der Druckaufträge' }
  ];

  var state = { meta: null, filter: {}, route: null, token: 0, timer: null, stand: null, idZaehler: 0, detailWahl: null };
  var loginOffen = false;      // Anmeldeseite wird gerade angezeigt
  var loginFehlerEl = null;    // Meldungsbereich der Anmeldeseite
  var kopfName = 'X-DS-Anfrage';
  var mainEl = document.getElementById('main');

  // ---------- Hilfen ----------
  function api(path, opt) {
    opt = opt || {};
    var method = opt.method || 'GET';
    var init = { method: method, credentials: 'same-origin', headers: { Accept: 'application/json' } };
    if (method !== 'GET') init.headers[kopfName] = '1';
    // Automatische Aktualisierung: verlaengert die Sitzung auf dem Server nicht
    if (opt.auto) init.headers['X-DS-Auto'] = '1';
    if (opt.body !== undefined) { init.headers['Content-Type'] = 'application/json'; init.body = JSON.stringify(opt.body); }
    return fetch(path, init).then(function (r) {
      return r.text().then(function (t) {
        var j = null;
        try { j = t ? JSON.parse(t) : null; } catch (e) { j = null; }
        // Sitzung abgelaufen oder nicht vorhanden: Anmeldeseite zeigen
        if (r.status === 401 && j && j.anmeldung && !opt.ohneLogin) {
          var ea = new Error('Bitte anmelden.');
          ea.anmeldung = true;
          zeigeLogin();
          throw ea;
        }
        if (!r.ok) {
          var ef = new Error((j && j.fehler) ? j.fehler : ('Fehler ' + r.status + (r.statusText ? ' ' + r.statusText : '')));
          ef.status = r.status;
          throw ef;
        }
        return j;
      });
    });
  }
  function pad(n) { return (n < 10 ? '0' : '') + n; }
  function iso(d) { return d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()); }
  function addTage(d, n) { return new Date(d.getFullYear(), d.getMonth(), d.getDate() + n); }
  function heute() { var j = state.meta && state.meta.jetzt ? DSC.parseKey(state.meta.jetzt) : null; return j || new Date(); }
  function datumDe(k) { var d = DSC.parseKey(k); return d ? pad(d.getDate()) + '.' + pad(d.getMonth() + 1) + '.' + d.getFullYear() : String(k || ''); }
  function zeitDe(s) { var m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(s || ''); return m ? m[3] + '.' + m[2] + '.' + m[1] + ' ' + m[4] + ':' + m[5] : (s || '-'); }
  function enc(s) { return encodeURIComponent(String(s)); }
  function nextId(p) { state.idZaehler++; return (p || 'f') + state.idZaehler; }
  function leeren(el) { while (el.firstChild) el.removeChild(el.firstChild); return el; }

  // ---------- Ladeanzeige ----------
  // Schmaler Balken am oberen Rand (nach 0,15 s) und ein Hinweisfeld mit Spinner, Prozent, Schritt und Dauer (nach 0,6 s).
  // Schnelle Seiten zeigen so nichts. Der Server meldet keinen echten Fortschritt: der Prozentwert ist eine Schaetzung aus der
  // letzten Ladezeit der Seite (localStorage) und springt bei echten Schritten ("Antwort erhalten" -> "Seite wird aufgebaut").
  // Automatische Aktualisierungen laufen still (opt.still), ausser eine sichtbare Ladung ist gerade aktiv.
  var Lader = (function () {
    var BALKEN_NACH = 150, HINWEIS_NACH = 600, SCHAETZ_MAX = 0.9, STANDARD_MS = 2500, LANG_MS = 15000, SPEICHER = 'ds-ladezeiten';
    var el = null, lauf = null, aus = null;
    var KEIN = { stufe: function () {}, fertig: function () {}, fehler: function () {} };

    function dauern() {
      try { var j = JSON.parse(localStorage.getItem(SPEICHER) || '{}'); return j && typeof j === 'object' ? j : {}; } catch (e) { return {}; }
    }
    function merke(schluessel, ms) {
      if (!schluessel || !(ms > 0)) return;
      try {
        var d = dauern(), alt = d[schluessel];
        d[schluessel] = Math.round(alt > 0 ? 0.6 * alt + 0.4 * ms : ms);
        localStorage.setItem(SPEICHER, JSON.stringify(d));
      } catch (e) { /* ohne Speicher */ }
    }
    function bauen() {
      if (el) return;
      el = {
        balken: H('div', { class: 'ladebalken', role: 'progressbar', 'aria-label': 'Seite wird geladen', 'aria-valuemin': '0', 'aria-valuemax': '100', 'aria-valuenow': '0', hidden: true }, H('div', { class: 'ladebalken-fuell' })),
        hinweis: H('div', { class: 'ladehinweis', hidden: true }),
        name: H('span', { class: 'ladename' }),
        prozent: H('span', { class: 'ladeprozent', 'aria-hidden': 'true' }),
        schritt: H('span', { class: 'ladeschritt', 'aria-live': 'polite' }),
        dauer: H('span', { class: 'ladedauer', 'aria-hidden': 'true' }),
        spur: H('div', { class: 'ladespur', 'aria-hidden': 'true' })
      };
      el.fuell = el.balken.firstChild;
      el.spurFuell = H('div', { class: 'ladespur-fuell' });
      el.spur.appendChild(el.spurFuell);
      el.hinweis.appendChild(H('span', { class: 'ladekreis', 'aria-hidden': 'true' }));
      el.hinweis.appendChild(H('div', { class: 'ladetext' },
        H('div', { class: 'ladezeile' }, el.name, el.prozent),
        H('div', { class: 'ladezeile unter' }, el.schritt, el.dauer),
        el.spur));
      document.body.appendChild(el.balken);
      document.body.appendChild(el.hinweis);
    }
    function schaetzung(r, t) {
      var p = SCHAETZ_MAX * (1 - Math.exp(-t / (r.typisch / 2.2)));
      // Dauert es deutlich laenger als sonst, kriecht der Balken weiter, damit man sieht, dass noch gearbeitet wird
      if (t > 3 * r.typisch) p += 0.07 * (1 - Math.exp(-(t - 3 * r.typisch) / 10000));
      if (r.aufbau) p = Math.max(p, SCHAETZ_MAX);
      return Math.max(p, r.boden);
    }
    function zeige(r, p, t) {
      var pr = Math.max(0, Math.min(100, Math.round(p * 100)));
      el.fuell.style.transform = 'scaleX(' + p.toFixed(3) + ')';
      el.spurFuell.style.transform = 'scaleX(' + p.toFixed(3) + ')';
      el.balken.setAttribute('aria-valuenow', String(pr));
      el.prozent.textContent = pr + ' %';
      var text = r.beendet ? (r.fehler ? 'Laden fehlgeschlagen' : 'Fertig')
        : t >= LANG_MS ? 'Das dauert länger als üblich ...'
        : r.aufbau ? 'Seite wird aufgebaut ...'
        : p < 0.35 ? 'Daten werden abgefragt ...' : 'Daten werden ausgewertet ...';
      if (el.schritt.textContent !== text) el.schritt.textContent = text;
      el.dauer.textContent = t >= 2000 ? Math.floor(t / 1000) + ' s' : '';
    }
    function tick(r) {
      if (lauf !== r || r.beendet) return;
      var t = Date.now() - r.t0;
      r.angezeigt = Math.max(r.angezeigt, schaetzung(r, t));
      if (t >= BALKEN_NACH && el.balken.hidden) { el.balken.hidden = false; el.balken.classList.remove('weg', 'fehler'); }
      if (t >= HINWEIS_NACH && el.hinweis.hidden) { el.hinweis.hidden = false; el.hinweis.classList.remove('weg'); }
      zeige(r, r.angezeigt, t);
    }
    function verstecke() {
      if (!el) return;
      el.balken.hidden = true; el.hinweis.hidden = true;
      el.balken.classList.remove('weg', 'fehler'); el.hinweis.classList.remove('weg', 'fehler');
      el.fuell.style.transform = 'scaleX(0)'; el.spurFuell.style.transform = 'scaleX(0)';
    }
    function beende(r, fehler) {
      if (lauf !== r || r.beendet) return;
      r.beendet = true; r.fehler = !!fehler;
      clearInterval(r.timer);
      var sichtbar = !el.balken.hidden;
      if (!fehler) merke(r.schluessel, Date.now() - r.t0);
      if (!sichtbar) { lauf = null; verstecke(); return; }
      if (fehler) { el.balken.classList.add('fehler'); el.hinweis.classList.add('fehler'); r.angezeigt = Math.max(r.angezeigt, 0.15); }
      else r.angezeigt = 1;
      zeige(r, r.angezeigt, Date.now() - r.t0);
      // Kurz bei 100 % stehen lassen, dann ausblenden (Fehler: laenger, damit man es sieht)
      aus = setTimeout(function () {
        aus = null;
        if (lauf !== r) return;
        el.balken.classList.add('weg'); el.hinweis.classList.add('weg');
        aus = setTimeout(function () { aus = null; if (lauf === r) { lauf = null; verstecke(); } }, 250);
      }, fehler ? 700 : 200);
    }
    function handle(r) {
      return {
        stufe: function (s) { if (lauf === r && !r.beendet && s === 'aufbau') r.aufbau = true; },
        fertig: function () { beende(r, false); },
        fehler: function () { beende(r, true); }
      };
    }

    return {
      // opt: { name: 'Lade Übersicht', schluessel: '/uebersicht', still: true }
      start: function (opt) {
        opt = opt || {};
        bauen();
        var alt = lauf && !lauf.beendet ? lauf : null;
        // Stille Aktualisierung: bei laufender sichtbarer Ladung diese weiterfuehren, sonst nichts anzeigen
        if (opt.still) return alt ? handle(alt) : KEIN;
        if (aus) { clearTimeout(aus); aus = null; }
        if (alt) clearInterval(alt.timer);
        var typisch = dauern()[opt.schluessel] > 0 ? dauern()[opt.schluessel] : STANDARD_MS;
        var r = { t0: Date.now(), typisch: Math.max(800, Math.min(30000, typisch)), schluessel: opt.schluessel || '', aufbau: false, beendet: false, fehler: false,
          // Wechsel zwischen zwei Seiten: der Balken springt nicht zurueck
          boden: alt ? alt.angezeigt : 0, angezeigt: alt ? alt.angezeigt : 0, timer: null };
        lauf = r;
        el.name.textContent = opt.name || 'Lade Daten';
        el.balken.classList.remove('weg', 'fehler'); el.hinweis.classList.remove('weg', 'fehler');
        if (!alt) verstecke();
        r.timer = setInterval(function () { tick(r); }, 100);
        return handle(r);
      },
      // Sofort ausblenden (z. B. beim Wechsel zur Anmeldeseite)
      stopp: function () {
        if (aus) { clearTimeout(aus); aus = null; }
        if (lauf) { clearInterval(lauf.timer); lauf.beendet = true; }
        lauf = null;
        verstecke();
      }
    };
  })();

  // Ergebnis der Erreichbarkeitsprüfung (Ping, SNMP) eines Geräts als Marke und Kurztext. e = Objekt "erreichbarkeit" des Servers.
  function erreichbarkeitMarke(e) {
    if (!e || e.erreichbar === null || e.erreichbar === undefined) return H('span', { class: 'muted', text: '-', title: 'Noch nicht geprüft' });
    return badge(e.erreichbar ? 'ok' : 'offline', e.erreichbar ? 'Antwortet' : 'Keine Antwort');
  }
  function erreichbarkeitText(e) {
    if (!e) return '';
    var t = e.text || '';
    if (e.geprueft) t += (t ? ', ' : '') + 'geprüft ' + zeitDe(e.geprueft);
    return t;
  }
  function erreichbarkeitZelle(e) {
    if (!e || e.erreichbar === null || e.erreichbar === undefined) return erreichbarkeitMarke(e);
    return H('div', null, erreichbarkeitMarke(e), e.text ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: e.text }) : null,
      e.erreichbar === false && e.unerreichbarSeit ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'seit ' + zeitDe(e.unerreichbarSeit) }) : null);
  }
  function badge(art, text) { return H('span', { class: 'badge ' + art, text: text || STATUS[art] || art }); }
  function delta(neu, alt) {
    if (!alt || alt <= 0 || neu === null || neu === undefined) return null;
    var p = 100 * (neu - alt) / alt;
    return H('span', { class: 'delta ' + (p >= 0 ? 'auf' : 'ab'), text: DSC.fmt1(Math.abs(p)) + ' % zur Vorperiode' });
  }
  function zeitraumText(z) { return datumDe(z.von) + ' bis ' + datumDe(z.bis) + ' (' + z.tage + (z.tage === 1 ? ' Tag' : ' Tage') + ')'; }

  function card(titel, sub, body, werkzeug, cls) {
    return H('section', { class: 'card' + (cls ? ' ' + cls : '') },
      H('div', { class: 'card-kopf' }, H('div', null, H('h2', { text: titel }), sub ? H('div', { class: 'sub', text: sub }) : null), werkzeug ? H('div', { class: 'card-werkzeug' }, werkzeug) : null),
      body);
  }
  function tile(label, wert, zusatz, cls) {
    return H('section', { class: 'card tile' + (cls ? ' ' + cls : '') }, H('div', { class: 'label', text: label }), H('div', { class: 'wert' }, wert), zusatz ? H('div', { class: 'zusatz' }, zusatz) : null);
  }
  function seg(items, aktuell, setze) {
    var box = H('div', { class: 'seg', role: 'group' });
    function aktualisiere() { Array.prototype.forEach.call(box.children, function (b) { b.setAttribute('aria-pressed', b.getAttribute('data-k') === String(aktuell()) ? 'true' : 'false'); }); }
    items.forEach(function (it) {
      box.appendChild(H('button', { type: 'button', 'data-k': it.k, text: it.t, onclick: function () { setze(it.k); aktualisiere(); } }));
    });
    aktualisiere();
    return box;
  }
  function fehlerBox(msg, erneut) {
    return H('div', { class: 'fehlerbox' }, H('b', { text: 'Die Daten konnten nicht geladen werden. ' }), msg, erneut ? H('div', { style: { marginTop: '8px' } }, H('button', { class: 'btn', type: 'button', text: 'Erneut versuchen', onclick: erneut })) : null);
  }
  function link(pfad, opt) { return '#' + pfad + '?' + filterQs(opt); }
  // Standort und Raum eines Geraets als Text, z. B. "Beispielstandort, Raum A 204"
  function ortText(x) { return [x.standort, x.raum ? 'Raum ' + x.raum : ''].filter(Boolean).join(', '); }
  // Gerätename immer zusammen mit Standort und Raum: "Sekretariat (Musterstandort, Raum 204)"
  function geraetText(x) { var o = ortText(x); return x.name + (o ? ' (' + o + ')' : ''); }
  function geraetLink(id) { return link('/geraet/' + id, { standort: false, geraet: false }); }
  // Adresse (IP oder Hostname) eines Geräts als Link zu dessen Weboberfläche (neuer Tab). Die Adresse vom Server (url) hat Vorrang,
  // sonst http://Adresse[:Port]/. Nur Zeichen eines Hostnamens werden verlinkt, alles andere bleibt Text.
  function adresseLink(adresse, url, port) {
    var a = String(adresse || '').trim();
    if (!a) return null;
    var ziel = '';
    if (url && /^https?:\/\/[A-Za-z0-9._-]+(:[0-9]{1,5})?\/?$/.test(String(url))) ziel = String(url);
    else if (/^[A-Za-z0-9._-]+$/.test(a)) ziel = 'http://' + a + (port && /^[0-9]{1,5}$/.test(String(port)) ? ':' + port : '') + '/';
    if (!ziel) return H('span', { text: a });
    return H('a', { href: ziel, target: '_blank', rel: 'noopener noreferrer', title: 'Weboberfläche des Geräts öffnen', text: a, onclick: function (ev) { ev.stopPropagation(); } });
  }

  // ---------- Filter ----------
  function parseHash() {
    var raw = (location.hash || '').replace(/^#/, '') || '/uebersicht';
    var q = raw.indexOf('?');
    return { path: q < 0 ? raw : raw.slice(0, q), qs: new URLSearchParams(q < 0 ? '' : raw.slice(q + 1)) };
  }
  function ladeFilter(qs) {
    var m = state.meta;
    var bis = qs.get('bis') || iso(heute());
    var bd = DSC.parseKey(bis) || heute();
    var von = qs.get('von') || iso(addTage(bd, -((m.standardTage || 30) - 1)));
    state.filter = { von: von, bis: bis, standort: qs.get('standort') || '', geraet: qs.get('geraet') || '' };
  }
  function filterQs(opt) {
    opt = opt || {};
    var p = new URLSearchParams(), f = state.filter;
    if (opt.datum !== false) { p.set('von', f.von); p.set('bis', f.bis); }
    if (opt.standort !== false && f.standort) p.set('standort', f.standort);
    if (opt.geraet !== false && f.geraet) p.set('geraet', f.geraet);
    if (opt.extra) Object.keys(opt.extra).forEach(function (k) { p.set(k, opt.extra[k]); });
    return p.toString();
  }
  function setzeFilter(patch) {
    Object.keys(patch).forEach(function (k) { state.filter[k] = patch[k]; });
    // Zusätzliche Angaben der Seite (Benutzer, Drucker, Gruppe) bleiben beim Wechsel des Zeitraums erhalten
    var extra = {};
    ['benutzer', 'drucker', 'gruppe'].forEach(function (k) { var v = state.route.qs.get(k); if (v) extra[k] = v; });
    location.hash = '#' + state.route.path + '?' + filterQs({ extra: extra });
  }

  // ---------- Hilfen für anklickbare Diagramme ----------
  // Hat die aktuelle Seite den Filter (datum, standort, geraet)? Nur dann führen Knöpfe wie "Nur diesen Standort" zu einer sichtbaren Auswahl.
  function seiteHatFilter(name) {
    for (var i = 0; i < ROUTEN.length; i++) { if (ROUTEN[i].re.test(state.route.path)) return !!(ROUTEN[i].filter && ROUTEN[i].filter[name]); }
    return false;
  }
  // Knopf "Nur diesen Standort anzeigen" für eine Zeile mit standortNr (leer = Geräte ohne Standort)
  function standortAktion(x) {
    if (!x || x.standortNr === undefined || x.standortNr === null || !seiteHatFilter('standort')) return [];
    var wert = x.standortNr === '' ? '__leer__' : String(x.standortNr);
    if (state.filter.standort === wert) return [];
    return [{ text: 'Nur diesen Standort anzeigen', onKlick: function () { setzeFilter({ standort: wert, geraet: '' }); } }];
  }
  // Von und bis (YYYY-MM-DD) des Zeitabschnitts, den ein Balken eines Zeitdiagramms zeigt, begrenzt auf den gewählten Zeitraum
  function abschnittVonBis(key, raster, z) {
    var d = DSC.parseKey(key);
    if (!d) return null;
    var von = d, bis = d;
    if (raster === 'woche') bis = addTage(d, 6);
    else if (raster === 'monat') bis = new Date(d.getFullYear(), d.getMonth() + 1, 0);
    var v = iso(von), b = iso(bis);
    if (z && z.von && v < z.von) v = z.von;
    if (z && z.bis && b > z.bis) b = z.bis;
    return { von: v, bis: b };
  }
  // Knöpfe unter einem Balken eines Zeitdiagramms: nur diesen Tag, diese Woche oder diesen Monat anzeigen
  function zeitAktionen(schluessel, raster, z) {
    return function (i) {
      var g = abschnittVonBis(schluessel[i], raster, z);
      if (!g || (g.von === state.filter.von && g.bis === state.filter.bis)) return [];
      var was = raster === 'monat' ? 'diesen Monat' : raster === 'woche' ? 'diese Woche' : 'diesen Tag';
      return [{ text: 'Nur ' + was + ' anzeigen', onKlick: function () { setzeFilter({ von: g.von, bis: g.bis }); } }];
    };
  }
  function vorWort(raster) { return raster === 'monat' ? 'Vormonat' : raster === 'woche' ? 'Vorwoche' : 'Vortag'; }

  function presets() {
    var t = heute(), y = t.getFullYear(), mo = t.getMonth();
    return [
      { t: 'Heute', von: t, bis: t },
      { t: 'Gestern', von: addTage(t, -1), bis: addTage(t, -1) },
      { t: '7 Tage', von: addTage(t, -6), bis: t },
      { t: '30 Tage', von: addTage(t, -29), bis: t },
      { t: '90 Tage', von: addTage(t, -89), bis: t },
      { t: 'Dieser Monat', von: new Date(y, mo, 1), bis: t },
      { t: 'Vormonat', von: new Date(y, mo - 1, 1), bis: new Date(y, mo, 0) },
      { t: 'Dieses Jahr', von: new Date(y, 0, 1), bis: t }
    ];
  }

  function baueFilter(route) {
    var box = document.getElementById('filterzeile');
    var fid = document.activeElement && document.activeElement.getAttribute ? document.activeElement.getAttribute('data-fid') : null;
    leeren(box);
    if (!route.filter) return;
    var f = state.filter, m = state.meta, row = H('div', { class: 'filter' });

    if (route.filter.datum) {
      var pr = H('div', { class: 'presets', role: 'group', 'aria-label': 'Zeitraum' });
      presets().forEach(function (p) {
        var aktiv = iso(p.von) === f.von && iso(p.bis) === f.bis;
        pr.appendChild(H('button', { type: 'button', text: p.t, 'aria-pressed': aktiv ? 'true' : 'false', onclick: function () { setzeFilter({ von: iso(p.von), bis: iso(p.bis) }); } }));
      });
      row.appendChild(pr);
      var maxTag = iso(heute());
      if (f.von === f.bis) {
        // Einzelner Tag: ein Datumsfeld, Vortag und Folgetag
        var tagD = DSC.parseKey(f.bis) || heute();
        var tagFeld = H('input', { type: 'date', value: f.bis, max: maxTag, 'data-fid': 'tag', 'aria-label': 'Tag' });
        tagFeld.addEventListener('change', function () { if (tagFeld.value) setzeFilter({ von: tagFeld.value, bis: tagFeld.value }); });
        var schritt = H('div', { class: 'presets', role: 'group', 'aria-label': 'Tag wechseln' },
          H('button', { type: 'button', text: '‹ Vortag', onclick: function () { var t = iso(addTage(tagD, -1)); setzeFilter({ von: t, bis: t }); } }),
          H('button', { type: 'button', text: 'Folgetag ›', disabled: f.bis >= maxTag, onclick: function () { var t = iso(addTage(tagD, 1)); setzeFilter({ von: t, bis: t }); } }));
        row.appendChild(schritt);
        row.appendChild(H('label', null, 'Tag', tagFeld));
        row.appendChild(H('button', { class: 'btn klein', type: 'button', text: 'Zeitraum wählen', title: 'Wieder einen Zeitraum aus mehreren Tagen anzeigen',
          onclick: function () { setzeFilter({ von: iso(addTage(tagD, -((m.standardTage || 30) - 1))), bis: f.bis }); } }));
      } else {
        var von = H('input', { type: 'date', value: f.von, max: maxTag, 'data-fid': 'von', 'aria-label': 'Von' });
        var bis = H('input', { type: 'date', value: f.bis, max: maxTag, 'data-fid': 'bis', 'aria-label': 'Bis' });
        // Liegt ein Datum hinter dem anderen, zieht es dieses mit: So ergibt eine Eingabe einen einzelnen Tag
        var uebernehmen = function (quelle) {
          if (!von.value || !bis.value) return;
          var v = von.value, b = bis.value;
          if (v > b) { if (quelle === 'von') b = v; else v = b; }
          setzeFilter({ von: v, bis: b });
        };
        von.addEventListener('change', function () { uebernehmen('von'); });
        bis.addEventListener('change', function () { uebernehmen('bis'); });
        row.appendChild(H('label', null, 'von', von));
        row.appendChild(H('label', null, 'bis', bis));
        row.appendChild(H('button', { class: 'btn klein', type: 'button', text: 'Einzelner Tag', title: 'Nur den letzten Tag des Zeitraums anzeigen',
          onclick: function () { setzeFilter({ von: f.bis, bis: f.bis }); } }));
      }
    }
    if (route.filter.standort && (m.standorte.length > 0 || m.ohneStandort)) {
      var sel = H('select', { 'data-fid': 'standort', 'aria-label': 'Standort' });
      sel.appendChild(H('option', { value: '', text: 'Alle Standorte' }));
      m.standorte.forEach(function (s) { sel.appendChild(H('option', { value: s.nummer, text: s.name })); });
      if (m.ohneStandort) sel.appendChild(H('option', { value: '__leer__', text: '(ohne Standort)' }));
      sel.value = f.standort;
      sel.addEventListener('change', function () { setzeFilter({ standort: sel.value, geraet: '' }); });
      row.appendChild(sel);
    }
    if (route.filter.geraet) {
      var gs = H('select', { 'data-fid': 'geraet', 'aria-label': 'Gerät' });
      gs.appendChild(H('option', { value: '', text: 'Alle Geräte' }));
      m.geraete.forEach(function (g) {
        if (f.standort) {
          var s = g.standortNr || '';
          if (f.standort === '__leer__' ? s !== '' : s !== f.standort) return;
        }
        gs.appendChild(H('option', { value: String(g.id), text: geraetText(g) }));
      });
      gs.value = f.geraet;
      gs.addEventListener('change', function () { setzeFilter({ geraet: gs.value }); });
      row.appendChild(gs);
    }
    row.appendChild(H('span', { class: 'grow' }));
    row.appendChild(H('span', { class: 'stand', id: 'stand' }));
    row.appendChild(H('button', { class: 'btn klein', type: 'button', text: 'Aktualisieren', onclick: function () { render(); } }));
    box.appendChild(row);
    if (fid) { var el = box.querySelector('[data-fid="' + fid + '"]'); if (el) el.focus(); }
  }

  // ---------- Tabellen ----------
  // spalten: [{k, t, num, v(row), r(row), suche, nosort}]; opt: sort {k,dir}, suche, max
  function tabelle(spalten, zeilen, opt) {
    opt = opt || {};
    var sort = opt.sort || null;
    var text = '';
    var max = opt.max || 200;
    var alle = false;
    var wrap = H('div');
    var rahmen = H('div', { class: 'tabelle-rahmen' });
    var suchfeld = null;
    if (opt.suche) {
      suchfeld = H('input', { type: 'search', placeholder: opt.suche, 'aria-label': opt.suche, style: { marginBottom: '8px', minWidth: '240px' } });
      suchfeld.addEventListener('input', function () { text = suchfeld.value.trim().toLowerCase(); alle = false; zeichne(); });
      wrap.appendChild(suchfeld);
    }
    wrap.appendChild(rahmen);

    function vergleich(a, b) {
      if (a === b) return 0;
      if (a === null || a === undefined || a === '') return 1;
      if (b === null || b === undefined || b === '') return -1;
      if (typeof a === 'number' && typeof b === 'number') return a - b;
      return String(a).localeCompare(String(b), 'de', { numeric: true, sensitivity: 'base' });
    }
    function zeichne() {
      leeren(rahmen);
      var rows = zeilen.slice();
      if (text) {
        rows = rows.filter(function (r) {
          return spalten.some(function (c) { return c.suche !== false && String((c.v ? c.v(r) : '') === null ? '' : (c.v ? c.v(r) : '')).toLowerCase().indexOf(text) >= 0; });
        });
      }
      if (sort) {
        var sc = spalten.filter(function (c) { return c.k === sort.k; })[0];
        if (sc && sc.v) rows.sort(function (a, b) { var r = vergleich(sc.v(a), sc.v(b)); return sort.dir === 'desc' ? -r : r; });
      }
      var t = H('table', { class: 'tabelle' });
      var tr = H('tr');
      spalten.forEach(function (c) {
        var th = H('th', { class: c.num ? 'num' : '' });
        if (c.nosort || !c.v) th.textContent = c.t;
        else {
          if (sort && sort.k === c.k) th.setAttribute('aria-sort', sort.dir === 'desc' ? 'descending' : 'ascending');
          th.appendChild(H('button', { type: 'button', text: c.t, onclick: function () {
            sort = (sort && sort.k === c.k) ? { k: c.k, dir: sort.dir === 'asc' ? 'desc' : 'asc' } : { k: c.k, dir: c.num ? 'desc' : 'asc' };
            zeichne();
          } }));
        }
        tr.appendChild(th);
      });
      t.appendChild(H('thead', null, tr));
      var tb = H('tbody');
      var sicht = alle ? rows : rows.slice(0, max);
      sicht.forEach(function (r) {
        var z = H('tr');
        spalten.forEach(function (c) {
          var inhalt = c.r ? c.r(r) : (c.v ? c.v(r) : '');
          z.appendChild(H('td', { class: c.num ? 'num' : '' }, inhalt === null || inhalt === undefined ? '' : inhalt));
        });
        tb.appendChild(z);
      });
      t.appendChild(tb);
      rahmen.appendChild(t);
      if (rows.length === 0) rahmen.appendChild(H('div', { class: 'leer', text: opt.leer || 'Keine Einträge.' }));
      if (!alle && rows.length > max) {
        rahmen.appendChild(H('div', { style: { padding: '8px 0' } }, H('button', { class: 'btn klein', type: 'button', text: 'Alle ' + rows.length + ' anzeigen', onclick: function () { alle = true; zeichne(); } })));
      }
    }
    zeichne();
    return wrap;
  }

  function einfacheTabelle(kopf, zeilen, numAb) {
    var t = H('table', { class: 'tabelle eng' });
    t.appendChild(H('thead', null, H('tr', null, kopf.map(function (k, i) { return H('th', { class: (numAb !== undefined && i >= numAb) ? 'num' : '', text: k }); }))));
    var tb = H('tbody');
    zeilen.forEach(function (z) { tb.appendChild(H('tr', null, z.map(function (c, i) { return H('td', { class: (numAb !== undefined && i >= numAb) ? 'num' : '' }, c); }))); });
    t.appendChild(tb);
    return H('div', { class: 'tabellenansicht tabelle-rahmen' }, t);
  }

  // ---------- Diagrammkarte mit Tabellenansicht ----------
  // opt: titel, sub, modi [{k,t}], build(modus), tabelle(modus) -> {kopf, zeilen}, werkzeug
  function chartKarte(opt) {
    var modus = opt.modi && opt.modi.length ? opt.modi[0].k : null;
    if (opt.start && opt.modi && opt.modi.some(function (x) { return x.k === opt.start; })) modus = opt.start;
    var ansicht = 'chart';
    var body = H('div');
    var tools = [];
    function zeichne() {
      leeren(body);
      Tip.hide();
      if (ansicht === 'chart') body.appendChild(opt.build(modus));
      else { var t = opt.tabelle(modus); body.appendChild(einfacheTabelle(t.kopf, t.zeilen, 1)); }
    }
    if (opt.modi && opt.modi.length > 1) tools.push(seg(opt.modi, function () { return modus; }, function (k) { modus = k; zeichne(); }));
    tools.push(seg([{ k: 'chart', t: 'Diagramm' }, { k: 'tabelle', t: 'Tabelle' }], function () { return ansicht; }, function (k) { ansicht = k; zeichne(); }));
    if (opt.werkzeug) tools.push(opt.werkzeug);
    zeichne();
    return card(opt.titel, opt.sub, body, tools);
  }

  // ---------- Seitenreihen ----------
  function reiheModi(reihe, dw) {
    var s = reihe.serien, modi = [];
    if (s.gesamt) modi.push({ k: 'gesamt', t: 'Gesamt' });
    if (wegDa(dw) && dw.reihe) modi.push({ k: 'weg', t: 'Druckserver / direkt' });
    if (s.sw || s.farbe) modi.push({ k: 'fs', t: 'Farbe / SW' });
    if (s.kopie || s.druck || s.scan || s.fax) modi.push({ k: 'funktion', t: 'Funktion' });
    return modi;
  }
  function reiheSerien(reihe, modus, dw) {
    var s = reihe.serien, out = [];
    function add(k) { if (s[k]) out.push({ name: MN[k], color: MFARBE[k], values: s[k] }); }
    if (modus === 'weg') {
      WEG.forEach(function (w) {
        var werte = dw.reihe[w.k] || [];
        if (w.k === 'offen' && !werte.some(function (x) { return x > 0; })) return;
        out.push({ name: w.name, color: w.farbe, values: werte });
      });
    }
    else if (modus === 'fs') { add('sw'); add('farbe'); }
    else if (modus === 'funktion') { ['kopie', 'druck', 'scan', 'fax'].forEach(add); }
    else add('gesamt');
    return out;
  }
  // Seiten je Tag, Woche oder Monat. Ein Klick auf einen Balken (oder auf den Zeitabschnitt in der Tabelle) zeigt darunter die Daten
  // dahinter: die Tage des Balkens, die Standorte und die Geräte. Bei einem einzelnen Tag ist das Detail immer offen.
  // opt.geraetId: Seite eines Geräts (die Daten gelten dann nur für dieses Gerät, ohne Standort- und Geräteliste)
  function seitenKarte(titelBasis, reihe, z, dw, opt) {
    opt = opt || {};
    var modi = reiheModi(reihe, dw);
    var rast = z.raster;
    var lab = DSC.keyLabels(rast);
    var einheit = rast === 'monat' ? 'Monat' : rast === 'woche' ? 'Woche' : 'Tag';
    if (modi.length === 0) return card(titelBasis + ' pro ' + einheit, zeitraumText(z), H('div', { class: 'leer', text: 'Keine Seitenzähler zugeordnet.' }));
    var gewaehlt = -1;                 // Index des gewählten Balkens
    var chartEl = null;
    var feld = H('div', { class: 'detailfeld', 'aria-live': 'polite' });
    var zaehler = 0;                   // verwirft Antworten, wenn inzwischen ein anderer Balken gewählt wurde
    var einTag = reihe.schluessel.length === 1;
    var seite = seiteSchluessel(opt.geraetId);

    function schliessen() {
      zaehler++;
      gewaehlt = -1;
      state.detailWahl = null;
      if (chartEl && chartEl.waehle) chartEl.waehle(-1);
      leeren(feld);
    }
    function lade(i, still) {
      var key = reihe.schluessel[i];
      var mein = ++zaehler;
      leeren(feld).appendChild(H('div', { class: 'leer', text: 'Lade Daten zum Balken ...' }));
      api('/api/seiten/detail?' + seitenDetailQs(key, z, opt.geraetId), { auto: !!still }).then(function (d) {
        if (mein !== zaehler) return;
        leeren(feld).appendChild(seitenDetailAnsicht(d, lab, { dw: dw, geraetId: opt.geraetId, schliessen: einTag ? null : schliessen }));
        if (!still && feld.scrollIntoView) feld.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
      }).catch(function (e) {
        if (mein !== zaehler || e.anmeldung) return;
        leeren(feld).appendChild(fehlerBox(e.message, function () { lade(i, false); }));
      });
    }
    function oeffne(i, still) {
      if (i < 0 || i >= reihe.schluessel.length) return;
      gewaehlt = i;
      state.detailWahl = { seite: seite, schluessel: reihe.schluessel[i] };
      if (!einTag && chartEl && chartEl.waehle) chartEl.waehle(i);
      lade(i, still);
    }

    var karte = chartKarte({
      titel: titelBasis + ' pro ' + einheit, sub: zeitraumText(z), modi: modi, start: 'weg',
      build: function (modus) {
        chartEl = DSC.zeitChart({ titel: titelBasis, labels: reihe.schluessel, series: reiheSerien(reihe, modus, dw), kind: 'saeulen', xTick: lab.tick, xTitle: lab.title, wertMax: true,
          onKlick: function (i) { oeffne(i, false); }, auswahl: gewaehlt });
        return chartEl;
      },
      tabelle: function (modus) {
        var se = reiheSerien(reihe, modus, dw);
        return { kopf: [einheit].concat(se.map(function (x) { return x.name; })), zeilen: reihe.schluessel.map(function (k, i) {
          var knopf = H('button', { type: 'button', class: 'linkknopf', text: lab.title(k), title: 'Daten dahinter anzeigen', 'aria-pressed': i === gewaehlt ? 'true' : 'false', onclick: function () { oeffne(i, false); } });
          return [knopf].concat(se.map(function (x) { return fmt(x.values[i]); }));
        }) };
      }
    });
    karte.appendChild(feld);

    // Nach dem Neuaufbau der Seite (automatische Aktualisierung) bleibt der gewählte Balken offen; ein einzelner Tag zeigt sein Detail immer
    var wahl = state.detailWahl;
    var i0 = wahl && wahl.seite === seite ? reihe.schluessel.indexOf(wahl.schluessel) : -1;
    if (i0 >= 0) oeffne(i0, true);
    else if (einTag) oeffne(0, true);
    return karte;
  }

  // Schlüssel der Seite samt Zeitraum und Filter: das gewählte Detail gilt nur dafür
  function seiteSchluessel(geraetId) { return state.route.path + '?' + filterQs() + (geraetId ? '&g=' + geraetId : ''); }
  // Anfrage für die Daten hinter einem Balken: derselbe Zeitraum und Filter wie das Diagramm, dazu der Schlüssel des Balkens
  function seitenDetailQs(schluessel, z, geraetId) {
    var p = new URLSearchParams(), f = state.filter;
    p.set('von', z.von); p.set('bis', z.bis);
    p.set('schluessel', schluessel);
    if (geraetId) p.set('geraet', String(geraetId));
    else {
      if (f.standort) p.set('standort', f.standort);
      if (f.geraet) p.set('geraet', f.geraet);
    }
    return p.toString();
  }

  // Die Daten hinter einem Balken: Kopf mit Summen, Tage (bei Woche und Monat), Standorte und Geräte
  function seitenDetailAnsicht(d, lab, opt) {
    var ab = d.abschnitt, dwd = d.druckweg, weg = !!(dwd && dwd.verfuegbar && opt.dw && wegDa(opt.dw));
    var root = H('div', { class: 'detail' });
    var titel = lab.title(ab.schluessel);
    var zeitText = ab.tage === 1 ? null : zeitraumText({ von: ab.von, bis: ab.bis, tage: ab.tage });
    var aktionen = H('div', { class: 'detail-aktionen' });
    if (ab.von !== d.zeitraum.von || ab.bis !== d.zeitraum.bis) {
      aktionen.appendChild(H('button', { class: 'btn klein', type: 'button', text: ab.tage === 1 ? 'Nur diesen Tag anzeigen' : 'Nur diesen Zeitraum anzeigen', onclick: function () { setzeFilter({ von: ab.von, bis: ab.bis }); } }));
    }
    if (state.meta.admin) aktionen.appendChild(H('a', { class: 'btn klein', href: '#/benutzer?von=' + enc(ab.von) + '&bis=' + enc(ab.bis), text: 'Benutzer dieses ' + (ab.tage === 1 ? 'Tages' : 'Zeitraums') }));
    if (opt.schliessen) aktionen.appendChild(H('button', { class: 'btn klein', type: 'button', text: 'Schließen', 'aria-label': 'Daten zum Balken schließen', onclick: opt.schliessen }));
    root.appendChild(H('div', { class: 'detail-kopf' }, H('div', null, H('h3', { text: titel }), zeitText ? H('div', { class: 'sub', text: zeitText }) : null), aktionen));

    // Spalten der Kennzahlen: Gesamt immer, die übrigen nur, wenn im Balken Seiten dazu vorkommen
    var spalten = ['gesamt', 'farbe', 'sw', 'kopie', 'druck', 'scan', 'fax'].filter(function (k) { return k === 'gesamt' || (d.summen[k] || 0) > 0; });
    var summen = H('div', { class: 'detail-summen' });
    spalten.forEach(function (k) { summen.appendChild(H('div', { class: 'detail-summe' }, H('div', { class: 'label' }, H('i', { style: { background: MFARBE[k] } }), MN[k]), H('div', { class: 'wert', text: fmt(d.summen[k] || 0) }))); });
    if (weg) WEG.forEach(function (w) { if (w.k !== 'offen' || dwd.offen > 0) summen.appendChild(H('div', { class: 'detail-summe' }, H('div', { class: 'label' }, H('i', { style: { background: w.farbe } }), w.kurz), H('div', { class: 'wert', text: fmt(dwd[w.k] || 0) }))); });
    root.appendChild(summen);
    if ((d.summen.gesamt || 0) <= 0 && !d.geraete.length) {
      root.appendChild(H('div', { class: 'leer', text: 'In diesem ' + (ab.tage === 1 ? 'Tag' : 'Zeitraum') + ' wurden keine Seiten gezählt.' }));
      return root;
    }

    function wegSpalten(wert) {
      var cs = [];
      if (!weg) return cs;
      cs.push({ k: 'server', t: 'Druckserver', num: true, suche: false, v: function (x) { return wert(x).server; }, r: function (x) { return fmt(wert(x).server); } });
      cs.push({ k: 'direkt', t: 'Direkt am Gerät', num: true, suche: false, v: function (x) { return wert(x).direkt; }, r: function (x) { return fmt(wert(x).direkt); } });
      if (dwd.offen > 0) cs.push({ k: 'offen', t: 'Ohne Aufteilung', num: true, suche: false, v: function (x) { return wert(x).offen; }, r: function (x) { return fmt(wert(x).offen); } });
      return cs;
    }
    function kennzahlSpalten(summe) {
      return spalten.map(function (k) { return { k: k, t: MN[k], num: true, suche: false, v: function (x) { return summe(x)[k] || 0; }, r: function (x) { return fmt(summe(x)[k] || 0); } }; });
    }
    var leerWeg = { server: 0, direkt: 0, offen: 0 };

    var oben = H('div', { class: 'grid' + (d.standorte.length > 1 && ab.tage > 1 && !opt.geraetId ? ' c2 detail-oben' : '') });
    if (ab.tage > 1) {
      var ct = [{ k: 'tag', t: 'Tag', v: function (x) { return x.tag; }, r: function (x) { return H('button', { type: 'button', class: 'linkknopf', text: DSC.fmtTagLang(x.tag), title: 'Nur diesen Tag anzeigen', onclick: function () { setzeFilter({ von: x.tag, bis: x.tag }); } }); } }]
        .concat(kennzahlSpalten(function (x) { return x.summen; }), wegSpalten(function (x) { return x.druckweg || leerWeg; }));
      oben.appendChild(card('Tage', 'Die Seiten je Tag. Ein Klick auf den Tag zeigt nur diesen Tag.', tabelle(ct, d.tage, { sort: { k: 'tag', dir: 'asc' }, leer: 'Keine Tage.', max: 100 })));
    }
    if (d.standorte.length > 1 && !opt.geraetId) {
      oben.appendChild(card('Standorte', 'Seiten je Standort in diesem ' + (ab.tage === 1 ? 'Tag' : 'Zeitraum'),
        DSC.balken({ zeilen: d.standorte.map(function (x) { return { name: x.name, wert: x.wert, aktionen: standortAktion(x) }; }), einheit: 'Seiten' })));
    }
    if (oben.children.length) root.appendChild(oben);

    if (!opt.geraetId) {
      var von = ab.von, bis = ab.bis;
      var cg = [
        { k: 'name', t: 'Gerät', v: function (x) { return x.name; }, r: function (x) { return H('div', null, H('a', { href: '#/geraet/' + x.id + '?von=' + enc(von) + '&bis=' + enc(bis), text: x.name }), x.modell ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.modell }) : null); } },
        { k: 'ort', t: 'Standort', v: function (x) { return ortText(x); } }
      ].concat(kennzahlSpalten(function (x) { return x.summen; }), wegSpalten(function (x) { return x.druckweg || leerWeg; }));
      root.appendChild(card('Geräte', d.geraete.length + (d.geraete.length === 1 ? ' Gerät' : ' Geräte') + ' mit Seiten in diesem ' + (ab.tage === 1 ? 'Tag' : 'Zeitraum'),
        tabelle(cg, d.geraete, { sort: { k: 'gesamt', dir: 'desc' }, suche: d.geraete.length > 10 ? 'Gerät, Standort oder Raum suchen' : null, leer: 'Keine Geräte mit Seiten.', max: 50 })));
    }
    return root;
  }

  // ---------- Druckweg: über den Druckserver oder direkt am Gerät ----------
  function wegDa(dw) { return !!(dw && dw.verfuegbar && dw.summen); }
  function prozent(teil, ganz) { return ganz > 0 ? DSC.fmt1(100 * teil / ganz) + ' %' : '-'; }
  function wegLegende(mitOffen) {
    var l = H('div', { class: 'legende' });
    WEG.forEach(function (w) { if (w.k !== 'offen' || mitOffen) l.appendChild(H('span', { title: w.hilfe }, H('i', { style: { background: w.farbe } }), w.name)); });
    return l;
  }
  // Breiter Balken aus den Teilen eines Ganzen, jeder Teil mit Tooltip. Mit detail (DSC.detailFeld) lassen sich die Teile anklicken.
  function wegBalken(x, cls, detail) {
    var total = (x.server || 0) + (x.direkt || 0) + (x.offen || 0);
    var bar = H('div', { class: 'wegbalken' + (cls ? ' ' + cls : ''), role: detail ? 'group' : 'img', 'aria-label': WEG.map(function (w) { return w.name + ' ' + fmt(x[w.k] || 0) + ' Seiten'; }).join(', ') });
    var segs = [], gewaehlt = null;
    function oeffne(w, v, seg) {
      if (gewaehlt === w.k && detail.offen()) { detail.schliesse(); return; }
      gewaehlt = w.k;
      segs.forEach(function (e) { e.classList.toggle('gewaehlt', e === seg); e.setAttribute('aria-pressed', e === seg ? 'true' : 'false'); });
      detail.zeige({ titel: w.name, zeilen: [{ farbe: w.farbe, name: 'Seiten', wert: fmt(v), anteil: prozent(v, total) }], fakten: [['Gesamt', fmt(total) + ' Seiten'], ['Erklärung', w.hilfe || '']].filter(function (f) { return f[1]; }) });
    }
    WEG.forEach(function (w, i) {
      var v = x[w.k] || 0;
      if (v <= 0 || total <= 0) return;
      var seg = H('div', { class: 'marke t' + ((i % 2) + 1), style: { flex: String(v), background: w.farbe } });
      seg.addEventListener('pointermove', function (e) { Tip.show(w.name, [{ farbe: w.farbe, name: prozent(v, total), wert: fmt(v) + ' Seiten' }], e.clientX, e.clientY, detail ? 'Klicken für Einzelheiten' : null); });
      seg.addEventListener('pointerleave', function () { Tip.hide(); });
      if (detail) {
        seg.classList.add('klickbar');
        seg.setAttribute('tabindex', '0'); seg.setAttribute('role', 'button'); seg.setAttribute('aria-pressed', 'false');
        seg.setAttribute('aria-label', w.name + ': ' + fmt(v) + ' Seiten (' + prozent(v, total) + '). Einzelheiten anzeigen');
        seg.addEventListener('click', function () { oeffne(w, v, seg); });
        seg.addEventListener('keydown', function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); oeffne(w, v, seg); } });
        segs.push(seg);
      }
      bar.appendChild(seg);
    });
    return bar;
  }
  // Karte mit der Aufteilung: zwei große Zahlen, ein Balken, Hinweise zur Zählweise. kopien: Seiten laut Kopienzähler (optional).
  function druckwegKarte(dw, z, kopien, einGeraet) {
    var titel = 'Druckserver oder direkt am Gerät';
    if (!dw) return null;
    var einstDs = state.meta.admin ? H('a', { href: '#/einstellungen/druckserver', text: 'Einstellungen > Druckserver' }) : 'Einstellungen > Druckserver';
    if (!wegDa(dw)) {
      var text;
      if (dw.meldung) text = H('div', { class: 'leer' }, 'Die Aufteilung konnte nicht berechnet werden.', state.meta.admin ? ' ' + dw.meldung : '');
      else if (dw.erfasstAb) text = H('div', { class: 'leer' }, 'Im gewählten Zeitraum sind noch keine Druckaufträge erfasst (Erfassung seit ' + datumDe(dw.erfasstAb) + '). Die Seiten lassen sich deshalb nicht aufteilen.');
      else text = H('div', { class: 'leer' }, 'Es sind noch keine Druckaufträge des Windows-Druckservers erfasst, die Seiten lassen sich deshalb nicht aufteilen. ', dw.erfassung ? 'Die Erfassung ist eingeschaltet, die Aufteilung erscheint mit dem ersten Druckauftrag.' : ['Die Erfassung wird unter ', einstDs, ' eingeschaltet.']);
      return card(titel, 'Wie viele Seiten über den Windows-Druckserver gedruckt und wie viele direkt am Gerät kopiert oder gedruckt wurden', text);
    }
    var s = dw.summen, geteilt = s.server + s.direkt;
    var body = H('div');
    var zahlen = H('div', { class: 'wegzahlen' });
    WEG.forEach(function (w) {
      if (w.k === 'offen') return;
      var zusatz = w.hilfe;
      zahlen.appendChild(H('div', { class: 'wegzahl' },
        H('div', { class: 'label' }, H('i', { style: { background: w.farbe } }), w.name),
        H('div', { class: 'wert' }, fmt(s[w.k]), H('span', { class: 'anteil', text: prozent(s[w.k], geteilt) })),
        H('div', { class: 'zusatz', text: zusatz }),
        w.k === 'direkt' && kopien !== undefined && kopien !== null && !s.offen && kopien > 0 && kopien <= s.direkt
          ? H('div', { class: 'zusatz', text: 'davon laut Kopienzähler ' + fmt(kopien) + ' Kopien, ' + fmt(s.direkt - kopien) + ' weitere Seiten' }) : null));
    });
    body.appendChild(zahlen);
    if (geteilt + s.offen > 0) { var wegDetail = DSC.detailFeld(); body.appendChild(wegBalken(s, 'gross', wegDetail)); body.appendChild(wegDetail.el); }
    else body.appendChild(H('div', { class: 'leer', text: 'Keine Seiten im Zeitraum.' }));

    var hinweise = [];
    if (s.offen > 0) hinweise.push(H('span', null, H('b', { text: fmt(s.offen) + ' Seiten ohne Aufteilung: ' }), 'Die Druckaufträge sind erst seit dem ' + datumDe(dw.erfasstAb) + ' gespeichert, für die Tage davor gibt es nur den Zählerstand. Die Prozentwerte gelten für die Zeit ab diesem Tag. '));
    if (!dw.erfassung) hinweise.push(H('span', null, H('b', { text: 'Die Erfassung der Druckaufträge ist ausgeschaltet. ' }), 'Neue Seiten zählen deshalb alle als direkt (', einstDs, '). '));
    if (dw.geraeteOhne > 0 && !einGeraet) hinweise.push(H('span', null, fmt(dw.geraeteOhne) + (dw.geraeteOhne === 1 ? ' Gerät hat' : ' Geräte haben') + ' keinen zugeordneten Drucker auf dem Druckserver und ' + (dw.geraeteOhne === 1 ? 'zählt' : 'zählen') + ' vollständig als direkt',
      state.meta.admin ? [' (', H('a', { href: '#/einstellungen/geraete', text: 'Drucker zuordnen' }), '). '] : '. '));
    if (einGeraet && dw.geraeteMit === 0 && geteilt > 0) hinweise.push(H('span', null, 'Diesem Gerät ist kein Drucker des Druckservers zugeordnet, alle Seiten zählen als direkt',
      state.meta.admin ? [' (', H('a', { href: '#/einstellungen/geraete', text: 'Drucker zuordnen' }), '). '] : '. '));
    if (s.verfallen > 0) hinweise.push(H('span', null, 'Der Druckserver meldet ' + fmt(s.gemeldet) + ' Seiten, davon sind ' + fmt(s.verfallen) + ' nicht am Zähler der Geräte angekommen (abgebrochene oder nicht abgeholte Aufträge) und nicht mitgezählt. '));
    if (dw.ohneGeraet > 0) hinweise.push(H('span', null, fmt(dw.ohneGeraet) + ' Seiten liefen über Drucker des Druckservers, die keinem Gerät zugeordnet sind, und fehlen hier. '));
    hinweise.push(H('span', null, 'Zählweise: „Über den Druckserver“ sind die Seiten der erfassten Druckaufträge, „Direkt am Gerät“ ist der Zählerstand des Geräts abzüglich dieser Seiten.'));
    body.appendChild(H('div', { class: 'weghinweis' }, hinweise));
    return card(titel, zeitraumText(z), body);
  }
  // Balkenliste (z. B. Top-Geräte), jeder Balken nach Druckweg geteilt. zeilen: [{name, sub, href, wert, druckweg, aktionen}]
  // Ein Klick auf eine Zeile zeigt die Einzelheiten (Seiten über den Druckserver, direkt am Gerät, ohne Aufteilung)
  function wegBalkenListe(zeilen) {
    if (!zeilen.length) return H('div', { class: 'leer', text: 'Keine Daten im Zeitraum.' });
    var mitOffen = false;
    zeilen.forEach(function (x) { if (x.druckweg && x.druckweg.offen > 0) mitOffen = true; });
    var z2 = zeilen.map(function (x) {
      var w = x.druckweg || { server: 0, direkt: 0, offen: x.wert };
      var summe = (w.server || 0) + (w.direkt || 0) + (w.offen || 0);
      var teile = WEG.filter(function (t) { return (w[t.k] || 0) > 0 || t.k !== 'offen'; });
      return {
        name: x.name, sub: x.sub, href: x.href, wert: x.wert, aktionen: x.aktionen,
        spur: summe > 0 ? wegBalken(w) : H('div', { class: 'fuell', style: { width: '100%' } }),
        tipp: teile.map(function (t) { return { farbe: t.farbe, name: t.name, wert: fmt(w[t.k] || 0) + (summe > 0 ? ' (' + prozent(w[t.k] || 0, summe) + ')' : '') }; }),
        details: teile.map(function (t) { return [t.name, fmt(w[t.k] || 0) + ' Seiten' + (summe > 0 ? ' (' + prozent(w[t.k] || 0, summe) + ')' : '')]; })
      };
    });
    return H('div', null, wegLegende(mitOffen), DSC.balken({ zeilen: z2, einheit: 'Seiten' }));
  }

  // ---------- Seite: Uebersicht ----------
  // Teil der Statusleiste "Geräte": beim Klick erscheint die Liste der Geräte mit diesem Status (aus der Geräteliste der Seite Geräte)
  function statusTeil(status, name, wert, farbe, hilfe) {
    return {
      name: name, wert: wert, farbe: farbe, details: [['Bedeutung', hilfe]],
      aktionen: [{ text: 'Alle Geräte anzeigen', href: link('/geraete', { geraet: false }) }],
      laden: function () {
        return api('/api/geraete?' + filterQs()).then(function (d) {
          var liste = arr(d.geraete).filter(function (x) { return x.status === status; });
          if (!liste.length) return H('div', { class: 'muted', text: 'Keine Geräte mit diesem Status.' });
          var ul = H('ul', { class: 'chart-detail-liste' });
          liste.slice(0, 15).forEach(function (x) {
            var e = x.erreichbarkeit && x.erreichbarkeit.text ? x.erreichbarkeit.text : '';
            ul.appendChild(H('li', null, H('a', { href: geraetLink(x.id), text: x.name }),
              ortText(x) ? H('span', { class: 'muted', text: ortText(x) }) : null,
              (status === 'keine_daten' || status === 'offline') ? H('span', { class: 'muted', text: 'Letzte Daten: ' + zeitDe(x.zuletzt) + (e ? ' - ' + e : '') }) : null));
          });
          if (liste.length > 15) ul.appendChild(H('li', { class: 'muted', text: '... und ' + (liste.length - 15) + ' weitere (siehe Seite Geräte)' }));
          return ul;
        });
      }
    };
  }

  function viewUebersicht(d) {
    var root = H('div');
    var z = d.zeitraum, s = d.summen, g = d.geraete;
    if (d.zuordnungFehlt) {
      root.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Seitenzähler fehlen. ' }), 'Es ist noch kein Zähler der Kennzahl „Gesamt“ zugeordnet, daher sind keine Seitenzahlen zu sehen. ',
        state.meta.admin ? H('a', { href: '#/einstellungen/zaehler', text: 'Zähler zuordnen' }) : 'Bitte einen Administrator bitten, die Zähler zuzuordnen.'));
    }
    var hero = H('section', { class: 'card tile heldin' }, H('div', { class: 'label', text: 'Seiten im Zeitraum' }),
      H('div', { class: 'wert', text: s.gesamt !== undefined ? fmt(s.gesamt) : '-' }),
      H('div', { class: 'zusatz' }, zeitraumText(z), s.gesamt !== undefined && d.vorher.gesamt ? [H('br'), delta(s.gesamt, d.vorher.gesamt)] : null));
    var farbTile = null;
    if (s.farbe !== undefined && s.sw !== undefined && (s.farbe + s.sw) > 0) {
      farbTile = tile('Farbanteil', DSC.fmt1(100 * s.farbe / (s.farbe + s.sw)) + ' %', fmt(s.farbe) + ' Farbseiten, ' + fmt(s.sw) + ' Schwarzweiß');
    } else farbTile = tile('Farbanteil', '-', 'Zähler für Farbe und Schwarzweiß fehlen');
    var tonerTile = tile('Toner kritisch', H('span', { text: fmt(d.toner.kritisch) }), fmt(d.toner.warnung) + ' weitere niedrig (bis ' + state.meta.toner.warn + ' %)');
    var aktiv = g.gesamt - g.inaktiv;
    var statusDetail = H('div', { class: 'chart-detail-host' });       // die Liste zum gewählten Status erscheint unter den Kacheln, nicht in der schmalen Kachel
    var statusTile = H('section', { class: 'card tile' }, H('div', { class: 'label', text: 'Geräte' }), H('div', { class: 'wert', text: g.ok + ' von ' + aktiv }),
      H('div', { class: 'zusatz' }, g.gesamt === 0 ? 'Keine Geräte' : DSC.segBalken([
        statusTeil('ok', 'In Ordnung', g.ok, 'var(--good)', 'Die letzten Daten sind aktuell, das Gerät meldet keinen Fehler.'),
        statusTeil('fehler', 'Fehler', g.fehler, 'var(--crit)', 'Das Gerät meldet einen Fehler (zum Beispiel Papierstau oder Tonerende).'),
        statusTeil('keine_daten', 'Keine Daten', g.keineDaten || 0, 'var(--warn)', 'Das Gerät antwortet auf Ping oder SNMP, liefert aber seit längerer Zeit keine Daten. Das Problem liegt bei der Abfrage (Community, Freigabe, Profil).'),
        statusTeil('offline', 'Nicht erreichbar', g.offline, 'var(--serious)', 'Seit längerer Zeit keine Daten, und das Gerät antwortet weder auf Ping noch auf SNMP (Gerät aus, Netzwerk oder Firewall).'),
        statusTeil('inaktiv', 'Inaktiv', g.inaktiv, 'var(--muted)', 'Seit langer Zeit keine Daten oder noch nie abgefragt; das Gerät zählt nicht mit.')], { einheit: 'Geräte', detailHost: statusDetail })));
    root.appendChild(H('div', { class: 'grid hero' }, hero, farbTile, tonerTile, statusTile));
    root.appendChild(statusDetail);

    // Aufteilung der Seiten: über den Druckserver gedruckt oder direkt am Gerät kopiert bzw. gedruckt
    var wegKarte = druckwegKarte(d.druckweg, z, s.kopie, false);
    if (wegKarte) root.appendChild(H('div', { class: 'grid' }, wegKarte));

    root.appendChild(H('div', { class: 'grid' }, seitenKarte('Seiten', d.reihe, z, d.druckweg)));

    var c2 = H('div', { class: 'grid c2' });
    if (d.wochentage) {
      var wt = d.wochentage;
      c2.appendChild(chartKarte({
        titel: 'Durchschnitt je Wochentag', sub: 'Seiten pro Tag, gemittelt über den Zeitraum',
        build: function () { return DSC.zeitChart({ titel: 'Wochentage', labels: wt.map(function (x) { return x.name; }), series: [{ name: 'Ø Seiten', color: 'var(--s1)', values: wt.map(function (x) { return x.wert; }) }], kind: 'saeulen', xTick: function (k) { return k; }, xTitle: function (k) { return k; }, wertMax: true, hoehe: 200, vorName: 'Vortag', anteil: false }); },
        tabelle: function () { return { kopf: ['Wochentag', 'Ø Seiten'], zeilen: wt.map(function (x) { return [x.name, fmt(x.wert)]; }) }; }
      }));
    }
    c2.appendChild(card('Seiten je Standort', 'Die zehn größten Standorte',
      DSC.balken({ zeilen: d.topStandorte.map(function (x) { return { name: x.name, wert: x.wert, aktionen: standortAktion(x) }; }), einheit: 'Seiten' })));
    root.appendChild(c2);

    var c3 = H('div', { class: 'grid c2' });
    var topZeilen = d.topGeraete.map(function (x) { return { name: x.name, sub: ortText(x), wert: x.wert, href: geraetLink(x.id), druckweg: x.druckweg }; });
    c3.appendChild(card('Geräte mit den meisten Seiten', 'Top 10 im Zeitraum' + (wegDa(d.druckweg) ? ', geteilt nach Druckserver und direkt am Gerät' : ''),
      wegDa(d.druckweg) ? wegBalkenListe(topZeilen) : DSC.balken({ zeilen: topZeilen, einheit: 'Seiten' })));
    c3.appendChild(card('Handlungsbedarf', d.handlung.length ? d.handlung.length + ' Hinweise, kritische zuerst' : null, handlungsListe(d.handlung)));
    root.appendChild(c3);
    return root;
  }

  function handlungsListe(liste) {
    if (!liste.length) return H('div', { class: 'leer' }, badge('ok', 'In Ordnung'), ' Keine offenen Hinweise.');
    var ul = H('ul', { class: 'liste' });
    liste.slice(0, 14).forEach(function (e) {
      ul.appendChild(H('li', null, badge(e.stufe, STUFE[e.stufe]), H('a', { class: 'wo', href: geraetLink(e.geraetId), text: e.geraet }), H('span', { class: 'was', text: e.text + (ortText(e) ? ' (' + ortText(e) + ')' : '') })));
    });
    var rest = liste.length - 14;
    var box = H('div', null, ul);
    if (rest > 0) box.appendChild(H('div', { class: 'muted', style: { paddingTop: '6px' }, text: '+ ' + rest + ' weitere (siehe Material und Fehler)' }));
    return box;
  }

  // ---------- Seite: Geraete ----------
  function viewGeraete(d) {
    var root = H('div');
    var z = d.zeitraum;
    var cols = [
      { k: 'name', t: 'Gerät', v: function (g) { return g.name; }, r: function (g) { return H('div', null, H('a', { href: geraetLink(g.id), text: g.name }), g.modell ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: g.modell }) : null); } },
      { k: 'standort', t: 'Standort', v: function (g) { return g.standort; } },
      { k: 'raum', t: 'Raum', v: function (g) { return g.raum; } },
      { k: 'status', t: 'Status', v: function (g) { return g.status; }, suche: false, r: function (g) { return badge(g.status); } },
      { k: 'erreichbar', t: 'Erreichbarkeit', suche: false, v: function (g) { return g.erreichbarkeit && g.erreichbarkeit.erreichbar !== null ? (g.erreichbarkeit.erreichbar ? 1 : 0) : null; }, r: function (g) { return erreichbarkeitZelle(g.erreichbarkeit); } },
      { k: 'seiten', t: 'Seiten', num: true, v: function (g) { return g.seiten.gesamt === undefined ? null : g.seiten.gesamt; }, r: function (g) { return g.seiten.gesamt === undefined ? '-' : fmt(g.seiten.gesamt); }, suche: false },
      { k: 'server', t: 'Druckserver', num: true, suche: false, weg: true, v: function (g) { return wegWert(g, 'server'); }, r: function (g) { return wegZelle(g, 'server'); } },
      { k: 'direkt', t: 'Direkt am Gerät', num: true, suche: false, weg: true, v: function (g) { return wegWert(g, 'direkt'); }, r: function (g) { return wegZelle(g, 'direkt'); } },
      { k: 'farbe', t: 'Farbanteil', num: true, suche: false, v: function (g) { var f = g.seiten.farbe, w = g.seiten.sw; return (f === undefined || w === undefined || f + w === 0) ? null : 100 * f / (f + w); }, r: function (g) { var f = g.seiten.farbe, w = g.seiten.sw; return (f === undefined || w === undefined || f + w === 0) ? '-' : DSC.fmt1(100 * f / (f + w)) + ' %'; } },
      { k: 'toner', t: 'Toner (min.)', num: true, suche: false, v: function (g) { return g.tonerMin; }, r: function (g) { return g.tonerMin === null ? '-' : g.tonerMin + ' %'; } },
      { k: 'stand', t: 'Zählerstand', num: true, suche: false, v: function (g) { return g.zaehlerstand; }, r: function (g) { return fmt(g.zaehlerstand); } },
      { k: 'zuletzt', t: 'Letzte Daten', suche: false, v: function (g) { return g.zuletzt; }, r: function (g) { return zeitDe(g.zuletzt); } }
    ];
    // Spalten zum Druckweg nur, wenn im Zeitraum Druckaufträge erfasst sind
    var mitWeg = wegDa({ verfuegbar: d.druckweg && d.druckweg.verfuegbar, summen: {} });
    if (!mitWeg) cols = cols.filter(function (c) { return !c.weg; });
    function wegWert(g, k) { var w = g.druckweg; return (!w || (w.server + w.direkt) <= 0) ? null : w[k]; }
    function wegZelle(g, k) {
      var w = g.druckweg;
      if (!w || (w.server + w.direkt) <= 0) return H('span', { class: 'muted', text: '-', title: w && w.offen > 0 ? 'Für diese Tage sind noch keine Druckaufträge erfasst' : 'Keine Seiten im Zeitraum' });
      if (k === 'server' && !w.zugeordnet) return H('span', { class: 'muted', text: '-', title: 'Diesem Gerät ist kein Drucker des Druckservers zugeordnet, alle Seiten zählen als direkt' });
      return H('span', { title: prozent(w[k], w.server + w.direkt) + ' der aufgeteilten Seiten' + (w.offen > 0 ? ', ' + fmt(w.offen) + ' Seiten ohne Aufteilung' : '') }, fmt(w[k]), H('span', { class: 'muted', style: { fontSize: '12px' }, text: ' ' + prozent(w[k], w.server + w.direkt) }));
    }
    var csv = H('a', { class: 'btn klein', href: '/api/export/geraete.csv?' + filterQs(), text: 'CSV-Export' });
    root.appendChild(card('Geräte', zeitraumText(z) + ' - ' + d.geraete.length + ' Geräte', tabelle(cols, d.geraete, { sort: { k: 'seiten', dir: 'desc' }, suche: 'Gerät, Standort, Raum oder Modell suchen', leer: 'Keine Geräte gefunden.' }), csv));
    return root;
  }

  // ---------- Seite: Geraet ----------
  function viewGeraet(d) {
    var root = H('div');
    var g = d.geraet, z = d.zeitraum;
    root.appendChild(H('div', { style: { margin: '2px 0 14px' } },
      H('a', { href: link('/geraete', { geraet: false }), text: '‹ Alle Geräte' }),
      H('div', { style: { display: 'flex', gap: '12px', alignItems: 'center', flexWrap: 'wrap', marginTop: '6px' } },
        H('h1', { text: g.name, style: { fontSize: '22px' } }), badge(g.status)),
      ortText(g) ? H('div', { class: 'ink2', style: { fontWeight: '600' }, text: ortText(g) }) : null,
      H('div', { class: 'ink2' }, [g.hersteller, g.modell, g.seriennummer ? 'SN ' + g.seriennummer : ''].filter(Boolean).join(' - ') + (g.ip && (g.hersteller || g.modell || g.seriennummer) ? ' - ' : ''), adresseLink(g.ip, g.url)),
      g.nameFreigabe && g.nameFreigabe !== g.name ? H('div', { class: 'muted', text: 'Freigabe auf dem Druckserver: ' + g.nameFreigabe }) : null,
      g.nameGemeldet && g.nameGemeldet !== g.name ? H('div', { class: 'muted', text: 'Name laut Gerät: ' + g.nameGemeldet }) : null,
      H('div', { class: 'muted', text: 'Letzte Daten: ' + zeitDe(g.zuletzt) }),
      g.erreichbarkeit && g.erreichbarkeit.erreichbar !== null ? H('div', { class: 'muted' }, 'Erreichbarkeit: ', erreichbarkeitMarke(g.erreichbarkeit), ' ' + erreichbarkeitText(g.erreichbarkeit) + (g.erreichbarkeit.erreichbar === false && g.erreichbarkeit.unerreichbarSeit ? ', ohne Antwort seit ' + zeitDe(g.erreichbarkeit.unerreichbarSeit) : '')) : null));

    var kachel = H('div', { class: 'grid c4' });
    Object.keys(d.summen).forEach(function (k) { kachel.appendChild(tile(MN[k] || k, fmt(d.summen[k]), 'Seiten im Zeitraum')); });
    if (Object.keys(d.summen).length) root.appendChild(kachel);

    var wegKarte = druckwegKarte(d.druckweg, z, d.summen.kopie, true);
    if (wegKarte) root.appendChild(H('div', { class: 'grid' }, wegKarte));

    root.appendChild(H('div', { class: 'grid' }, seitenKarte('Seiten', d.reihe, z, d.druckweg, { geraetId: g.id })));

    // Letzte Druckaufträge mit Benutzer (nur Administratoren)
    if (state.meta.admin) root.appendChild(H('div', { class: 'grid' }, geraetDruckeKarte(g, z)));

    var c2 = H('div', { class: 'grid c2' });
    // Toner und Verbrauchsmaterial
    var sw = state.meta.toner;
    var tl = H('div', { class: 'tonerliste' });
    d.toner.aktuell.forEach(function (t) {
      var name = (t.art === 'Toner' ? '' : t.art + ' ') + (t.farbe || '');
      tl.appendChild(H('div', { class: 'zeile' }, H('span', { class: 'tname' }, H('i', { style: { background: DSC.tonerFarbe(t.farbe) } }), name.trim() || t.art),
        DSC.fuellstand(t.prozent, DSC.tonerFarbe(t.farbe), t.art === 'Toner' ? sw : null)));
    });
    if (!d.toner.aktuell.length) tl.appendChild(H('div', { class: 'leer', text: 'Keine Angaben zum Verbrauchsmaterial.' }));
    c2.appendChild(card('Verbrauchsmaterial', 'Aktueller Stand', tl));

    var v = d.toner.verlauf, sk = Object.keys(v.serien);
    c2.appendChild(chartKarte({
      titel: 'Tonerverlauf', sub: 'Tiefster Stand je Tag, in Prozent',
      build: function () {
        return DSC.zeitChart({ titel: 'Tonerverlauf', labels: v.schluessel, kind: 'linie', yMax: 100, einheit: ' %', xTick: DSC.fmtTag, xTitle: DSC.fmtTagLang,
          series: sk.map(function (k) { return { name: k, color: DSC.tonerFarbe(k), values: v.serien[k] }; }) });
      },
      tabelle: function () { return { kopf: ['Tag'].concat(sk), zeilen: v.schluessel.map(function (k, i) { return [DSC.fmtTagLang(k)].concat(sk.map(function (n) { return v.serien[n][i] === null ? '-' : v.serien[n][i] + ' %'; })); }) }; }
    }));
    root.appendChild(c2);

    var c2b = H('div', { class: 'grid c2' });
    var st = H('div');
    if (d.status.length) {
      st.appendChild(einfacheTabelle(['Funktion', 'Status'], d.status.map(function (x) { return [x.funktion, x.text || (x.code === null ? '-' : String(x.code))]; })));
    } else st.appendChild(H('div', { class: 'leer', text: 'Keine Statusangaben.' }));
    c2b.appendChild(card('Gerätestatus', null, st));
    var pp = d.papier.length ? einfacheTabelle(['Quelle', 'Format', 'Typ', 'Füllstand', 'Status'], d.papier.map(function (p) { return [p.quelle, p.format, p.typ, p.fuellstand, /leer|empty/i.test(p.status) ? badge('kritisch', p.status) : /niedrig|low/i.test(p.status) ? badge('warnung', p.status) : p.status]; })) : H('div', { class: 'leer', text: 'Keine Angaben zum Papier.' });
    c2b.appendChild(card('Papier', null, pp));
    root.appendChild(c2b);

    var cz = [
      { k: 'name', t: 'Zähler', v: function (x) { return x.name; } },
      { k: 'kennung', t: 'Kennung', v: function (x) { return x.kennung; } },
      { k: 'gruppe', t: 'Gruppe', v: function (x) { return x.gruppe; } },
      { k: 'anzahl', t: 'Stand', num: true, v: function (x) { return x.anzahl; }, r: function (x) { return fmt(x.anzahl); }, suche: false },
      { k: 'metriken', t: 'Kennzahl', v: function (x) { return x.metriken.join(', '); }, r: function (x) { return x.metriken.length ? x.metriken.map(function (m) { return MN[m] || m; }).join(', ') : H('span', { class: 'muted', text: '-' }); } }
    ];
    root.appendChild(H('div', { class: 'grid' }, card('Zählerstände', 'Letzte Abfrage', tabelle(cz, d.zaehler, { max: 60, leer: 'Keine Zählerstände.' }))));

    var cf = [
      { k: 'meldung', t: 'Meldung', v: function (x) { return x.meldung || x.fehlercode; }, r: function (x) { return H('div', null, x.meldung || x.fehlercode, x.detail ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.detail }) : null); } },
      { k: 'code', t: 'Code', v: function (x) { return x.fehlercode; } },
      { k: 'erst', t: 'Erstmals', v: function (x) { return x.erst; }, r: function (x) { return zeitDe(x.erst); }, suche: false },
      { k: 'zuletzt', t: 'Zuletzt', v: function (x) { return x.zuletzt; }, r: function (x) { return zeitDe(x.zuletzt); }, suche: false },
      { k: 'n', t: 'Abfragen', num: true, v: function (x) { return x.n; }, r: function (x) { return fmt(x.n); }, suche: false }
    ];
    root.appendChild(H('div', { class: 'grid' }, card('Fehler im Zeitraum', null, tabelle(cf, d.fehler, { sort: { k: 'zuletzt', dir: 'desc' }, leer: 'Keine Fehler im Zeitraum.' }))));
    return root;
  }

  // Letzte Druckaufträge eines Geräts mit Benutzer (über die zugeordneten Drucker des Windows-Druckservers).
  // Personenbezogen: die Karte gibt es nur für Administratoren, der Server liefert die Daten auch nur ihnen.
  function geraetDruckeKarte(g, z) {
    var body = H('div', null, H('div', { class: 'leer', text: 'Die Druckaufträge werden geladen ...' }));
    var sub = H('div', { class: 'sub', text: 'Laut Windows-Druckserver' });
    var karte = H('section', { class: 'card' }, H('div', { class: 'card-kopf' }, H('div', null, H('h2', { text: 'Letzte Druckaufträge' }), sub)), body);
    var einst = H('a', { href: '#/einstellungen/geraete', text: 'Einstellungen > Geräte verwalten' });
    api('/api/druckserver/geraet/' + g.id + '/drucke?' + filterQs({ standort: false, geraet: false }), { auto: true }).then(function (r) {
      var drucker = arr(r.drucker), auftraege = arr(r.auftraege);
      leeren(body);
      if (!drucker.length) {
        body.appendChild(H('div', { class: 'leer' }, 'Diesem Gerät ist kein Drucker des Windows-Druckservers zugeordnet. Zuordnen unter ', einst, '.'));
        return;
      }
      sub.textContent = 'Über den Windows-Druckserver, Drucker: ' + drucker.map(druckerName).join(', ');
      if (!r.erfassung) body.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Die Erfassung der Druckaufträge ist ausgeschaltet. ' }), 'Neue Aufträge werden nicht gespeichert. Einschalten unter ', H('a', { href: '#/einstellungen/druckserver', text: 'Einstellungen > Druckserver' }), '.'));
      var k = r.kpi || {};
      body.appendChild(H('div', { class: 'ink2', style: { margin: '0 0 10px' }, text: 'Im Zeitraum ' + zeitraumText(r.zeitraum || z) + ': ' + fmt(k.auftraege || 0) + ' Aufträge, ' + fmt(k.seiten || 0) + ' Seiten, ' + fmt(k.benutzer || 0) + ' Benutzer.' }));
      var cols = [
        { k: 'zeit', t: 'Zeit', suche: false, v: function (x) { return x.zeit; }, r: function (x) { return zeitDe(x.zeit); } },
        { k: 'benutzer', t: 'Benutzer', v: function (x) { return (x.name || '') + ' ' + x.benutzer; }, r: function (x) {
          return H('div', null, H('a', { href: benutzerLink('/benutzer/detail', { benutzer: x.benutzer, drucker: '', gruppe: '' }), text: benutzerName(x) }), x.name ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.benutzer }) : null);
        } },
        { k: 'client', t: 'Arbeitsplatz', v: function (x) { return x.client; } }
      ];
      if (drucker.length > 1) cols.push({ k: 'drucker', t: 'Drucker', v: function (x) { return x.drucker; } });
      cols.push({ k: 'seiten', t: 'Seiten', num: true, suche: false, v: function (x) { return x.seiten; }, r: function (x) { return fmt(x.seiten); } });
      cols.push({ k: 'bytes', t: 'Größe', num: true, suche: false, v: function (x) { return x.bytes; }, r: function (x) { return bytesText(x.bytes); } });
      if (r.dokumentnamen) cols.push({ k: 'dokument', t: 'Dokument', v: function (x) { return x.dokument; } });
      body.appendChild(tabelle(cols, auftraege, { suche: auftraege.length > 10 ? 'Benutzer oder Arbeitsplatz suchen' : null, sort: { k: 'zeit', dir: 'desc' }, max: 25, leer: 'Für dieses Gerät sind noch keine Druckaufträge gespeichert.' }));
      var fuss = [];
      if (r.gesamt > auftraege.length) fuss.push('Die letzten ' + auftraege.length + ' von ' + fmt(r.gesamt) + ' gespeicherten Aufträgen.');
      fuss.push('Gezählt wird, was der Druckserver an das Gerät weitergegeben hat (Seiten einschließlich Kopien). Kopien und Drucke direkt am Gerät erscheinen hier nicht. Nur für Administratoren sichtbar.');
      body.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', marginTop: '8px' }, text: fuss.join(' ') }));
    }).catch(function (e) {
      if (e.anmeldung) return;
      leeren(body).appendChild(meldungBox('fehler', 'Die Druckaufträge konnten nicht geladen werden: ' + e.message));
    });
    return karte;
  }

  // ---------- Seite: Material ----------
  function viewMaterial(d) {
    var root = H('div');
    var sw = d.schwellen;
    var nKrit = 0, nWarn = 0;
    d.geraete.forEach(function (g) {
      if (g.status === 'inaktiv' || g.tonerMin === null) return;
      if (g.tonerMin <= sw.kritisch) nKrit++; else if (g.tonerMin <= sw.warn) nWarn++;
    });
    root.appendChild(H('div', { class: 'grid c3' }, tile('Toner kritisch', String(nKrit), 'Höchstens ' + sw.kritisch + ' % Rest'), tile('Toner niedrig', String(nWarn), 'Höchstens ' + sw.warn + ' % Rest'), tile('Geräte', String(d.geraete.length), 'Im Filter')));
    var nurNiedrig = false;
    var host = H('div');
    function liste() {
      leeren(host);
      var rows = d.geraete.filter(function (g) { return !nurNiedrig || (g.status !== 'inaktiv' && g.tonerMin !== null && g.tonerMin <= sw.warn); });
      var cols = [
        { k: 'name', t: 'Gerät', v: function (g) { return g.name; }, r: function (g) { return H('a', { href: geraetLink(g.id), text: g.name }); } },
        { k: 'standort', t: 'Standort', v: function (g) { return g.standort; } },
        { k: 'raum', t: 'Raum', v: function (g) { return g.raum; } },
        { k: 'toner', t: 'Toner', suche: false, v: function (g) { return g.tonerMin; }, r: function (g) {
          var cell = H('div');
          g.material.filter(function (m) { return m.art === 'Toner' && m.prozent !== null && m.prozent >= 0; }).forEach(function (m) {
            cell.appendChild(H('span', { class: 'tw', title: m.farbe }, H('i', { style: { background: DSC.tonerFarbe(m.farbe) } }), m.prozent + ' %'));
          });
          if (g.tonerMin !== null && g.status !== 'inaktiv') {
            if (g.tonerMin <= sw.kritisch) cell.appendChild(badge('kritisch', 'Kritisch'));
            else if (g.tonerMin <= sw.warn) cell.appendChild(badge('warnung', 'Niedrig'));
          }
          return cell;
        } },
        { k: 'min', t: 'Niedrigster', num: true, suche: false, v: function (g) { return g.tonerMin; }, r: function (g) { return g.tonerMin === null ? '-' : g.tonerMin + ' %'; } },
        { k: 'papier', t: 'Papier', suche: false, nosort: true, v: function (g) { return g.papier.length; }, r: function (g) {
          var probleme = g.papier.filter(function (p) { return /leer|niedrig|empty|low/i.test(p.status); });
          if (!g.papier.length) return H('span', { class: 'muted', text: '-' });
          if (!probleme.length) return 'In Ordnung';
          return H('div', null, probleme.map(function (p) { return H('div', null, badge(/leer|empty/i.test(p.status) ? 'kritisch' : 'warnung', p.status), ' ' + [p.quelle, p.format].filter(Boolean).join(' ')); }));
        } },
        { k: 'status', t: 'Gerät', suche: false, v: function (g) { return g.status; }, r: function (g) { return badge(g.status); } }
      ];
      host.appendChild(tabelle(cols, rows, { sort: { k: 'min', dir: 'asc' }, suche: 'Gerät, Standort oder Raum suchen', leer: 'Keine Geräte gefunden.' }));
    }
    liste();
    var filter = seg([{ k: 'alle', t: 'Alle Geräte' }, { k: 'niedrig', t: 'Nur niedrig / kritisch' }], function () { return nurNiedrig ? 'niedrig' : 'alle'; }, function (k) { nurNiedrig = (k === 'niedrig'); liste(); });
    root.appendChild(H('div', { class: 'grid' }, card('Verbrauchsmaterial und Papier', 'Aktueller Stand der letzten Abfrage', host, filter)));
    return root;
  }

  // ---------- Seite: Fehler ----------
  function viewFehler(d) {
    var root = H('div');
    var z = d.zeitraum, lab = DSC.keyLabels('tag');
    root.appendChild(H('div', { class: 'grid c3' }, tile('Aktuelle Fehler', String(d.aktuell.length), d.aktuell.length ? 'Auf ' + new Set(d.aktuell.map(function (x) { return x.geraetId; })).size + ' Geräten' : 'Keine Fehler gemeldet'),
      tile('Verschiedene Fehler im Zeitraum', String(d.haeufig.length), zeitraumText(z))));
    var ca = [
      { k: 'geraet', t: 'Gerät', v: function (x) { return x.geraet; }, r: function (x) { return H('a', { href: geraetLink(x.geraetId), text: x.geraet }); } },
      { k: 'standort', t: 'Standort', v: function (x) { return x.standort; } },
      { k: 'raum', t: 'Raum', v: function (x) { return x.raum; } },
      { k: 'meldung', t: 'Meldung', v: function (x) { return x.meldung || x.code; }, r: function (x) { return H('div', null, x.meldung || x.code, x.detail ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.detail }) : null); } },
      { k: 'code', t: 'Code', v: function (x) { return x.code; } },
      { k: 'zeit', t: 'Stand', suche: false, v: function (x) { return x.zeit; }, r: function (x) { return zeitDe(x.zeit); } }
    ];
    root.appendChild(H('div', { class: 'grid' }, card('Aktuelle Fehler', null, tabelle(ca, d.aktuell, { leer: 'Zurzeit sind keine Fehler gemeldet.' }))));
    root.appendChild(H('div', { class: 'grid' }, chartKarte({
      titel: 'Geräte mit Fehlern pro Tag', sub: zeitraumText(z),
      build: function () { return DSC.zeitChart({ titel: 'Geräte mit Fehlern', labels: d.verlauf.schluessel, series: [{ name: 'Geräte mit Fehlern', color: 'var(--crit)', values: d.verlauf.werte }], kind: 'saeulen', xTick: lab.tick, xTitle: lab.title, wertMax: true, hoehe: 180, vorName: 'Vortag', aktionen: zeitAktionen(d.verlauf.schluessel, 'tag', z) }); },
      tabelle: function () { return { kopf: ['Tag', 'Geräte mit Fehlern'], zeilen: d.verlauf.schluessel.map(function (k, i) { return [lab.title(k), fmt(d.verlauf.werte[i])]; }) }; }
    })));
    var ch = [
      { k: 'meldung', t: 'Meldung', v: function (x) { return x.meldung || x.code; } },
      { k: 'code', t: 'Code', v: function (x) { return x.code; } },
      { k: 'geraete', t: 'Geräte', num: true, suche: false, v: function (x) { return x.geraete; }, r: function (x) { return fmt(x.geraete); } },
      { k: 'abfragen', t: 'Abfragen', num: true, suche: false, v: function (x) { return x.abfragen; }, r: function (x) { return fmt(x.abfragen); } },
      { k: 'zuletzt', t: 'Zuletzt', suche: false, v: function (x) { return x.zuletzt; }, r: function (x) { return zeitDe(x.zuletzt); } }
    ];
    root.appendChild(H('div', { class: 'grid' }, card('Häufigste Fehler', zeitraumText(z), tabelle(ch, d.haeufig, { sort: { k: 'abfragen', dir: 'desc' }, leer: 'Keine Fehler im Zeitraum.' }))));
    return root;
  }

  // ---------- Einstellungen ----------
  function feld(label, control, hilfe) {
    var id = nextId();
    if (control.tagName === 'DIV') { var inp = control.querySelector('input,select,textarea'); if (inp) inp.id = id; }
    else control.id = id;
    return H('div', { class: 'feld' }, H('label', { for: id, text: label }), control, hilfe ? H('div', { class: 'hilfe', text: hilfe }) : null);
  }
  function meldungBox(art, text) { return H('div', { class: 'meldung ' + art, role: art === 'fehler' ? 'alert' : 'status', text: text }); }

  function unterNav(aktiv) {
    var teile = [['allgemein', 'Allgemein'], ['abfrage', 'Abfrage'], ['druckserver', 'Druckserver'], ['standorte', 'Standorte'], ['zugriff', 'Zugriff'], ['geraete', 'Geräte verwalten'], ['profile', 'SNMP-Profile'], ['email', 'E-Mail (SMTP)'], ['https', 'HTTPS'], ['anmeldung', 'Anmeldung'], ['berichte', 'Berichte'], ['zaehler', 'Zählerzuordnung'], ['system', 'System'], ['update', 'Update']];
    var nav = H('nav', { class: 'unternav', 'aria-label': 'Einstellungen' });
    teile.forEach(function (t) { nav.appendChild(H('a', { href: '#/einstellungen/' + t[0], text: t[1], 'aria-current': t[0] === aktiv ? 'page' : null })); });
    return nav;
  }

  function viewEinstellungen(tab) {
    var root = H('div');
    if (!state.meta.admin) {
      root.appendChild(H('div', { class: 'banner crit' }, H('b', { text: 'Nur für Administratoren. ' }), 'Sie sind als ' + (state.meta.anzeigename ? state.meta.anzeigename + ' (' + state.meta.benutzer + ')' : state.meta.benutzer) + ' angemeldet, dieses Konto gilt nicht als Administrator.'));
      root.appendChild(card('Zugriff auf die Einstellungen', null, H('div', null,
        H('p', { style: { marginTop: 0 }, text: 'Die Einstellungen ändern dürfen die Konten und Gruppen aus der Liste „Administratoren“ (Einstellungen > Allgemein). Solange diese Liste leer ist, gelten Domänen-Administratoren, lokale Administratoren des Servers und das Konto, unter dem der Server läuft.' }),
        H('p', { text: 'Wenn Ihr Konto dazugehören sollte, starten Sie den Server einmalig mit einer Liste, zum Beispiel:' }),
        H('pre', { style: { margin: '0 0 8px', padding: '8px 10px', background: 'var(--wash)', borderRadius: '6px', overflow: 'auto' }, text: "printstat run --db-server <datenbankserver> --administratoren \"" + state.meta.benutzer + "\"" }),
        H('p', { class: 'muted', style: { marginBottom: 0 }, text: 'Die Liste wird dabei in der Datenbank gespeichert und kann danach hier geändert werden.' }))));
      return Promise.resolve(root);
    }
    root.appendChild(unterNav(tab));
    var inhalt = H('div');
    root.appendChild(inhalt);
    var lade = {
      allgemein: tabAllgemein, abfrage: tabAbfrage, druckserver: tabDruckserver, standorte: tabStandorte, zugriff: tabZugriff, geraete: tabGeraete, profile: tabProfile, email: tabEmail, https: tabHttps, anmeldung: tabAnmeldung, berichte: tabBerichte, zaehler: tabZaehler, system: tabSystem, update: tabUpdate
    }[tab] || tabAllgemein;
    return lade(inhalt).then(function () { return root; });
  }

  function speichereEinstellungen(body) {
    return api('/api/einstellungen', { method: 'PUT', body: body }).then(function (r) {
      return api('/api/meta').then(function (m) { state.meta = m; kopfAktualisieren(); return r; });
    });
  }

  function tabAllgemein(host) {
    return api('/api/einstellungen').then(function (d) {
      var w = d.werte, el = {};
      function zahl(key, min, max) { el[key] = H('input', { type: 'number', value: w[key], min: min, max: max, style: { width: '120px' } }); return el[key]; }
      var form = H('form', { class: 'formular' });
      el['allgemein.titel'] = H('input', { type: 'text', value: w['allgemein.titel'], maxlength: 80, style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Titel', el['allgemein.titel'], 'Erscheint oben links und in den Berichten.'));
      form.appendChild(feld('Standardzeitraum (Tage)', zahl('allgemein.standard_tage', 1, 800)));
      form.appendChild(feld('Aktualisierung (Sekunden)', zahl('allgemein.auto_refresh_sekunden', 0, 3600), '0 schaltet die automatische Aktualisierung aus.'));
      form.appendChild(feld('Zwischenspeicher (Sekunden)', zahl('allgemein.cache_sekunden', 0, 3600), 'So lange bleiben berechnete Auswertungen im Speicher des Servers. 0 schaltet den Zwischenspeicher und den Hot Cache aus.'));
      var hot = H('input', { type: 'checkbox' }); hot.checked = w['allgemein.hotcache'] !== '0';
      form.appendChild(feld('Hot Cache', H('label', { class: 'zeile' }, hot, 'Auswertungen im Hintergrund vorberechnen'), 'Übersicht, Geräte, Material und Fehler (Standardzeitraum und die Zeiträume der Schaltflächen) werden nach jeder Geräteabfrage im Hintergrund neu berechnet und stehen beim Aufruf sofort bereit. Benutzte Ansichten mit anderem Filter bleiben ebenfalls aktuell. Kostet etwas Arbeitsspeicher und nach jedem Durchlauf etwas Datenbanklast.'));
      form.appendChild(feld('Toner niedrig ab (%)', zahl('allgemein.toner_warn', 1, 100)));
      form.appendChild(feld('Toner kritisch ab (%)', zahl('allgemein.toner_kritisch', 0, 100)));
      form.appendChild(feld('Nicht erreichbar nach (Minuten)', zahl('allgemein.offline_minuten', 5, 10080), 'Liefert ein Gerät so lange keine Daten, gilt es als nicht erreichbar.'));
      form.appendChild(feld('Inaktiv nach (Tage)', zahl('allgemein.inaktiv_tage', 1, 3650), 'Geräte ohne Daten über diesen Zeitraum werden nicht mehr als Störung gezählt.'));

      el['server.admins'] = H('textarea', { rows: 4, spellcheck: 'false' }); el['server.admins'].value = w['server.admins'];
      form.appendChild(feld('Administratoren', el['server.admins'], 'Ein Konto (DOMÄNE\\Name) oder eine Gruppe je Zeile. Bei leerer Liste sind Domänen-Administratoren und die lokalen Administratoren des Servers berechtigt. Dieselbe Liste lässt sich unter Einstellungen > Zugriff pflegen.'));
      form.appendChild(feld('Port', zahl('server.port', 1, 65535), 'Wird erst nach einem Neustart des Servers wirksam (aktuell ' + d.laufenderPort + ').'));

      var msg = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, msg));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(el).forEach(function (k) { werte[k] = el[k].value; });
        werte['allgemein.hotcache'] = hot.checked ? '1' : '0';
        speichern.disabled = true;
        speichereEinstellungen({ werte: werte }).then(function (r) { leeren(msg).appendChild(meldungBox('ok', 'Gespeichert.' + (r.neustartNoetig ? ' Der neue Port gilt nach einem Neustart des Servers.' : ''))); })
          .catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(form);
    });
  }

  function tabEmail(host) {
    return api('/api/einstellungen').then(function (d) {
      var w = d.werte, el = {};
      var form = H('form', { class: 'formular' });
      form.appendChild(H('p', { class: 'ink2', style: { margin: 0 }, text: 'Die Berichte werden über diesen SMTP-Server versendet. Das Kennwort wird verschlüsselt in der Datenbank gespeichert (nur mit dem Konto des Servers lesbar) und nie an den Browser gesendet.' }));
      el['smtp.host'] = H('input', { type: 'text', value: w['smtp.host'], placeholder: 'mail.example.com', style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('SMTP-Server', el['smtp.host']));
      el['smtp.port'] = H('input', { type: 'number', value: w['smtp.port'], min: 1, max: 65535, style: { width: '110px' } });
      form.appendChild(feld('Port', el['smtp.port'], 'Üblich: 25 (intern), 587 (STARTTLS). Port 465 mit sofortiger Verschlüsselung wird nicht unterstützt.'));
      el['smtp.verschluesselung'] = H('select', null, H('option', { value: 'keine', text: 'Keine' }), H('option', { value: 'starttls', text: 'STARTTLS' }));
      el['smtp.verschluesselung'].value = w['smtp.verschluesselung'];
      form.appendChild(feld('Verschlüsselung', el['smtp.verschluesselung']));
      el['smtp.helo'] = H('input', { type: 'text', value: w['smtp.helo'], maxlength: 255, placeholder: d.computername || 'drucker.example.org', autocomplete: 'off', spellcheck: false, style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('HELO-Name', el['smtp.helo'], 'Der Name, mit dem sich der Server beim Mailserver meldet (HELO/EHLO). Leer: Name dieses Computers' + (d.computername ? ' (' + d.computername + ')' : '') + '. Manche Mailserver verlangen den vollständigen Namen (z. B. drucker.example.org) oder lehnen den Computernamen ab.'));
      el['smtp.windows_konto'] = H('input', { type: 'checkbox' }); el['smtp.windows_konto'].checked = w['smtp.windows_konto'] === '1';
      form.appendChild(feld('Anmeldung', H('label', { class: 'zeile' }, el['smtp.windows_konto'], 'Windows-Konto des Servers verwenden'), 'Für Exchange oder Relays mit integrierter Anmeldung. Dann sind Benutzer und Kennwort nicht nötig.'));
      el['smtp.benutzer'] = H('input', { type: 'text', value: w['smtp.benutzer'], autocomplete: 'off', style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Benutzer', el['smtp.benutzer'], 'Leer lassen, wenn der Server keine Anmeldung verlangt.'));
      var pw = H('input', { type: 'password', autocomplete: 'new-password', placeholder: d.smtpPasswortGesetzt ? 'Gespeichert (leer lassen = unverändert)' : '', style: { width: '100%', maxWidth: '360px' } });
      var loesch = H('input', { type: 'checkbox' });
      var pwBox = H('div', null, pw, d.smtpPasswortGesetzt ? H('label', { class: 'zeile', style: { marginTop: '6px' } }, loesch, 'Gespeichertes Kennwort löschen') : null);
      form.appendChild(feld('Kennwort', pwBox));
      el['smtp.absender'] = H('input', { type: 'email', value: w['smtp.absender'], placeholder: 'printstat@example.com', style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Absenderadresse', el['smtp.absender']));
      el['smtp.absender_name'] = H('input', { type: 'text', value: w['smtp.absender_name'], maxlength: 100, style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Absendername', el['smtp.absender_name']));
      el['smtp.timeout_sekunden'] = H('input', { type: 'number', value: w['smtp.timeout_sekunden'], min: 5, max: 300, style: { width: '110px' } });
      form.appendChild(feld('Zeitlimit (Sekunden)', el['smtp.timeout_sekunden']));
      el['smtp.web_url'] = H('input', { type: 'text', value: w['smtp.web_url'], placeholder: 'http://' + location.host + '/', style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Adresse des Dashboards', el['smtp.web_url'], 'Wird in den Berichten als Link „Dashboard öffnen“ eingefügt (optional).'));

      function schalte() { var an = el['smtp.windows_konto'].checked; el['smtp.benutzer'].disabled = an; pw.disabled = an; }
      el['smtp.windows_konto'].addEventListener('change', schalte); schalte();

      var msg = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, msg));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(el).forEach(function (k) { werte[k] = el[k].type === 'checkbox' ? (el[k].checked ? '1' : '0') : el[k].value; });
        var body = { werte: werte };
        if (pw.value) body.smtpPasswort = pw.value;
        if (loesch.checked) body.smtpPasswortLoeschen = true;
        speichern.disabled = true;
        speichereEinstellungen(body).then(function () { pw.value = ''; leeren(msg).appendChild(meldungBox('ok', 'Gespeichert.')); setTimeout(function () { if (state.route && state.route.path === '/einstellungen/email') render(); }, 800); })
          .catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(form);

      // Test
      var an = H('input', { type: 'email', placeholder: 'empfaenger@example.com', style: { width: '260px' } });
      var tmsg = H('div');
      var senden = H('button', { class: 'btn', type: 'button', text: 'Testnachricht senden', onclick: function () {
        senden.disabled = true; leeren(tmsg);
        api('/api/smtp/test', { method: 'POST', body: { an: an.value } }).then(function (r) { tmsg.appendChild(meldungBox(r.ok ? 'ok' : 'fehler', r.meldung)); })
          .catch(function (er) { tmsg.appendChild(meldungBox('fehler', er.message)); }).then(function () { senden.disabled = false; });
      } });
      host.appendChild(H('div', { style: { marginTop: '22px' } }, card('Testnachricht', 'Zuerst speichern, dann testen. Der Versand verwendet die gespeicherten Einstellungen.', H('div', null, H('div', { class: 'aktionen' }, an, senden), H('div', { style: { marginTop: '10px' } }, tmsg)))));
    });
  }

  // ---------- Einstellungen > Anmeldung ----------
  function tabAnmeldung(host) {
    return Promise.all([api('/api/einstellungen'), api('/api/anmeldung', { ohneLogin: true })]).then(function (r) {
      var w = r[0].werte, info = r[1] || {}, el = {};
      var form = H('form', { class: 'formular' });
      if (state.meta.auth !== 'Login') {
        form.appendChild(H('div', { class: 'banner warn', style: { marginBottom: 0 }, text: 'Der Server läuft ohne Anmeldung (Startparameter -Auth Keine). Die Einstellungen unten gelten erst, wenn der Server ohne diesen Parameter gestartet wird.' }));
      }
      if (state.meta.auth === 'Login' && w['login.zertifikat_pruefen'] !== '1') {
        form.appendChild(H('div', { class: 'banner warn', style: { marginBottom: 0 }, text: 'Das Zertifikat des Domänencontrollers wird nicht geprüft. Bitte unten „Verbindung prüfen“ ausführen und danach „Zertifikat des Domänencontrollers prüfen“ einschalten.' }));
      }
      form.appendChild(H('p', { class: 'ink2', style: { margin: 0 }, text: 'Benutzer melden sich auf einer Anmeldeseite mit ihrem Active-Directory-Konto an. Der Server meldet sich dazu mit Name und Kennwort des Benutzers am Domänencontroller an (LDAP) und liest dessen Gruppen. Das Konto des Servers braucht keine Rechte im Verzeichnis. Es werden weder NTLM noch Kerberos im Browser verwendet, ein SPN ist nicht nötig.' }));
      var klein = { width: '100%', maxWidth: '360px' };
      el['login.domaene'] = H('input', { type: 'text', value: w['login.domaene'], maxlength: 255, placeholder: info.domaene || 'corp.example.org', autocomplete: 'off', spellcheck: 'false', style: klein });
      form.appendChild(feld('Domäne', el['login.domaene'], 'DNS-Name der Domäne. Leer: die Domäne, in der dieser Server Mitglied ist' + (info.domaene ? ' (erkannt: ' + info.domaene + ')' : '') + '. Nur Konten dieser Domäne können sich anmelden.'));
      el['login.server'] = H('input', { type: 'text', value: w['login.server'], maxlength: 255, placeholder: 'dc01.corp.example.org', autocomplete: 'off', spellcheck: 'false', style: klein });
      form.appendChild(feld('Domänencontroller', el['login.server'], 'Optional. Leer: ein Domänencontroller wird automatisch gefunden.'));
      el['login.verbindung'] = auswahl([['signiert', 'Signiert und verschlüsselt (Standard)'], ['ldaps', 'LDAPS, Port 636 (Zertifikat des Domänencontrollers nötig)']], w['login.verbindung'] || 'signiert');
      form.appendChild(feld('Verbindung zum Domänencontroller', el['login.verbindung'], 'Das Kennwort wird in beiden Fällen nicht im Klartext zum Domänencontroller übertragen. Beide Wege setzen ein Zertifikat auf dem Domänencontroller voraus.'));
      var zertPruefen = checkbox(w['login.zertifikat_pruefen'] === '1', 'Zertifikat des Domänencontrollers prüfen (empfohlen)');
      el['login.zertifikat_pruefen'] = zertPruefen.box;
      form.appendChild(feld('Echtheit des Domänencontrollers', zertPruefen.label, 'Der Server meldet sich nur an einem Domänencontroller an, dessen Zertifikat von einer Zertifizierungsstelle aus dem Zertifikatsspeicher dieses Rechners stammt und auf den Namen des Domänencontrollers ausgestellt ist. Ohne die Prüfung ist die Verbindung zwar verschlüsselt, ein Angreifer im Netz könnte sich aber als Domänencontroller ausgeben und Kennwörter mitlesen. Beim Speichern wird die Prüfung ausprobiert; schlägt sie fehl, bleibt die Einstellung unverändert.'));
      el['login.gruppen'] = textbereich(w['login.gruppen'], 4, 'Eine Gruppe je Zeile, z. B. DRUCKER-Benutzer');
      form.appendChild(feld('Zugelassene Gruppen', el['login.gruppen'], 'Zusätzliche Einschränkung: Ist die Liste gefüllt, dürfen sich nur Mitglieder dieser Gruppen anmelden (Name, DOMÄNE\\Name oder SID). Welche Standorte ein Konto sieht und ob es sich überhaupt anmelden darf, regelt Einstellungen > Zugriff. Administratoren (Einstellungen > Allgemein) können sich immer anmelden.'));
      el['login.leerlauf_minuten'] = H('input', { type: 'number', value: w['login.leerlauf_minuten'], min: 5, max: 1440, style: { width: '120px' } });
      form.appendChild(feld('Abmeldung nach Inaktivität (Minuten)', el['login.leerlauf_minuten'], 'Die automatische Aktualisierung des Dashboards hält die Sitzung nicht offen.'));
      el['login.max_stunden'] = H('input', { type: 'number', value: w['login.max_stunden'], min: 1, max: 168, style: { width: '120px' } });
      form.appendChild(feld('Längste Sitzungsdauer (Stunden)', el['login.max_stunden'], 'Danach ist eine neue Anmeldung nötig, auch bei laufender Nutzung.'));
      var nurHttps = checkbox(w['login.nur_https'] === '1', 'Anmeldung nur über HTTPS erlauben');
      el['login.nur_https'] = nurHttps.box;
      form.appendChild(feld('Verschlüsselung', nurHttps.label, 'Anmeldungen über HTTP werden abgelehnt, außer direkt auf dem Server. Zuerst unter „HTTPS“ ein Zertifikat einrichten und die HTTPS-Adresse testen, sonst sperren Sie sich aus.'));
      form.appendChild(H('p', { class: 'muted', style: { margin: 0 }, text: 'Schutz vor Raten: Fünf falsche Kennwörter für ein Konto oder zwanzig von einer Adresse innerhalb von zehn Minuten sperren die Anmeldung für fünf Minuten. Die Sitzungen liegen nur im Speicher des Servers und enden mit einem Neustart. Die Kontosperrung der Domäne kann durch falsche Kennwörter ebenfalls ausgelöst werden.' }));

      var msg = H('div'), pmsg = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      var pruefen = H('button', { class: 'btn', type: 'button', text: 'Verbindung prüfen', onclick: function () {
        pruefen.disabled = true; leeren(pmsg).appendChild(meldungBox('ok', 'Prüfe die Verbindung ...'));
        api('/api/anmeldung/test', { method: 'POST', body: {} }).then(function (t) {
          leeren(pmsg).appendChild(meldungBox(t.ok ? 'ok' : 'fehler', t.meldung));
          if (t.zertifikatMeldung) pmsg.appendChild(H('div', { style: { marginTop: '8px' } }, meldungBox(t.zertifikatOk && t.zertifikatGeprueft ? 'ok' : 'fehler', t.zertifikatMeldung)));
        })
          .catch(function (er) { leeren(pmsg).appendChild(meldungBox('fehler', er.message)); }).then(function () { pruefen.disabled = false; });
      } });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, msg));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(el).forEach(function (k) { werte[k] = el[k].type === 'checkbox' ? (el[k].checked ? '1' : '0') : el[k].value; });
        speichern.disabled = true;
        speichereEinstellungen({ werte: werte }).then(function () { leeren(msg).appendChild(meldungBox('ok', 'Gespeichert. Angemeldete Benutzer behalten ihre Sitzung bis zum nächsten Ablauf.')); })
          .catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(form);
      host.appendChild(H('div', { style: { marginTop: '22px' } }, card('Verbindung prüfen', 'Zuerst speichern, dann prüfen. Geprüft wird, ob der Server einen Domänencontroller erreicht und ob er dessen Zertifikat anerkennt. Konto und Gruppen liest der Server bei jeder Anmeldung mit den Zugangsdaten des Benutzers.', H('div', null, H('div', { class: 'aktionen' }, pruefen), H('div', { style: { marginTop: '10px' } }, pmsg)))));
    });
  }

  function tabSystem(host) {
    return Promise.all([api('/api/einstellungen'), api('/api/gesundheit')]).then(function (r) {
      var e = r[0], g = r[1];
      var anmeldung = { Login: 'Anmeldeseite mit Active-Directory-Konto', Keine: 'Keine (nur zum Testen, Einstellungen nur vom Server selbst)' }[e.auth] || e.auth;
      var wer = state.meta.anzeigename ? state.meta.anzeigename + ' (' + state.meta.benutzer + ')' : state.meta.benutzer;
      var rows = [
        ['Version', e.version], ['Copyright', e.copyright || '© 2026 Phillip Steffenhagen / bit-Systemberatung.'], ['Anmeldung', anmeldung], ['Port', e.httpsAktiv ? e.laufenderPort + ' (HTTP), ' + e.httpsPort + ' (HTTPS)' : String(e.laufenderPort) + ' (HTTP)'], ['Verbindung dieser Seite', location.protocol === 'https:' ? 'HTTPS (verschlüsselt)' : 'HTTP (unverschlüsselt)'], ['Angemeldet als', wer],
        ['Konto des Servers', e.serverKonto || '-'],
        ['Server gestartet', zeitDe(g.gestartet)], ['Geräte in der Datenbank', String(g.geraete)], ['Letzte Abfrage eines Geräts', zeitDe(g.letzteAbfrage)]
      ];
      if (g.hotcache) {
        var hc = g.hotcache;
        rows.push(['Hot Cache', !hc.aktiv ? 'Aus' : hc.ansichten + ' Ansichten bereit (' + (hc.bytes / 1048576).toFixed(1) + ' MB), ' + hc.treffer + ' Aufrufe sofort beantwortet, ' + hc.berechnet + ' bei Aufruf berechnet' + (hc.letzteAuffrischung ? ', zuletzt aufgefrischt ' + zeitDe(hc.letzteAuffrischung) : '')]);
      }
      if (g.abfrage) rows.push(['Geräteabfrage', g.abfrage.laeuft ? 'Läuft (' + g.abfrage.fertig + ' von ' + g.abfrage.gesamt + ' Geräten)' : g.abfrage.aktiv ? 'Aktiv, nächster Durchlauf ' + zeitDe(g.abfrage.naechster) : (g.abfrage.grund || 'Nicht aktiv')]);
      var msg = H('div');
      host.appendChild(card('System', null, H('div', null, einfacheTabelle(['Eigenschaft', 'Wert'], rows),
        H('div', { class: 'aktionen', style: { marginTop: '14px' } }, H('button', { class: 'btn', type: 'button', text: 'Zwischenspeicher leeren', onclick: function () {
          api('/api/cache/leeren', { method: 'POST', body: {} }).then(function () { leeren(msg).appendChild(meldungBox('ok', 'Der Zwischenspeicher wurde geleert.')); }).catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); });
        } }), msg))));
    });
  }

  // ---------- Einstellungen > Update ----------
  var updateStatus = null;
  // Hinweis in der Kopfzeile: nur fuer Administratoren, wenn auf GitHub eine neuere Version liegt
  function updateHinweisSetzen(s) {
    var a = document.getElementById('updateHinweis');
    if (!a) return;
    updateStatus = s;
    var neu = !!(s && s.verfuegbar && s.neueste);
    a.hidden = !neu;
    if (neu) { a.textContent = 'Update verfügbar: ' + s.neueste.version; a.title = 'Installiert ist Version ' + s.version; }
  }
  function updateHinweisLaden(nochmal) {
    if (!state.meta || !state.meta.admin) { updateHinweisSetzen(null); return; }
    api('/api/update', { auto: true }).then(function (s) {
      updateHinweisSetzen(s);
      // Die Suche laeuft beim ersten Aufruf im Hintergrund: einmal spaeter noch nachsehen
      if (nochmal && (s.pruefungLaeuft || (!s.geprueft && s.auto))) setTimeout(function () { updateHinweisLaden(false); }, 6000);
    }).catch(function () { updateHinweisSetzen(null); });
  }

  function tabUpdate(host) {
    return api('/api/update').then(function (s0) {
      var s = s0, gestoppt = false, timer = null, serverWeg = false, vorherVersion = s0.version;
      var oben = H('div'), form = H('form', { class: 'formular' }), meldung = H('div');
      updateHinweisSetzen(s);
      var uebersicht = card('Aktualisierung', 'Neue Versionen werden aus den Releases des GitHub-Repositorys geladen.', oben);
      host.appendChild(H('div', { class: 'grid' }, uebersicht, card('Einstellungen', null, form)));
      var stopp = function () { gestoppt = true; if (timer) clearTimeout(timer); };
      // Beim Verlassen der Seite nicht weiter nachfragen
      var wache = setInterval(function () { if (!document.body.contains(host)) { clearInterval(wache); stopp(); } }, 1000);

      function prozent(i) { return i.gesamt > 0 ? Math.max(0, Math.min(100, Math.round(100 * i.geladen / i.gesamt))) : 0; }
      var PHASEN = { laden: 'Paket laden', pruefen: 'Prüfen und testen', anwenden: 'Programm austauschen', neustart: 'Neustart' };

      function baueOben() {
        leeren(oben);
        var i = s.installation, n = s.neueste, rows = [];
        rows.push(['Installierte Version', s.version]);
        if (n) {
          rows.push(['Neueste Version auf GitHub', H('span', null, n.version + ' ', s.verfuegbar ? badge('warnung', 'Neuer') : badge('ok', 'Aktuell'))]);
          if (n.veroeffentlicht) rows.push(['Veröffentlicht', zeitDe(n.veroeffentlicht.replace('Z', ''))]);
          if (n.paket) rows.push(['Paket', n.paket.name + ' (' + bytesText(n.paket.groesse) + ')']);
          if (n.url) rows.push(['Seite des Releases', H('a', { href: n.url, target: '_blank', rel: 'noopener noreferrer', text: n.url })]);
        } else rows.push(['Neueste Version auf GitHub', s.pruefungLaeuft ? 'Wird gesucht …' : 'Noch nicht geprüft']);
        rows.push(['Zuletzt geprüft', s.geprueft ? zeitDe(s.geprueft) : '-']);
        rows.push(['Repository', s.repo + (s.tokenGesetzt ? ' (mit Token)' : ' (ohne Token)')]);
        oben.appendChild(einfacheTabelle(['Eigenschaft', 'Wert'], rows));

        if (s.fehler) oben.appendChild(H('div', { style: { marginTop: '12px' } }, meldungBox('fehler', s.fehler)));
        if (n && s.verfuegbar && n.notizen) {
          oben.appendChild(H('h3', { style: { margin: '16px 0 6px' }, text: 'Neu in ' + n.version }));
          oben.appendChild(H('pre', { class: 'updnotizen', text: n.notizen }));
        }
        if (s.verfuegbar && !i.laeuft && s.hindernis) oben.appendChild(H('div', { class: 'banner warn', style: { marginTop: '12px', marginBottom: 0 }, text: 'Die Installation ist nicht möglich: ' + s.hindernis }));

        if (i.phase === 'fehler') oben.appendChild(H('div', { style: { marginTop: '12px' } }, meldungBox('fehler', 'Die Aktualisierung ist fehlgeschlagen: ' + i.text + ' Die bisherige Version läuft unverändert weiter.')));
        if (i.laeuft) {
          var p = prozent(i), exakt = i.phase === 'laden' && i.gesamt > 0;
          var spur = H('div', { class: 'updspur', role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': 100, 'aria-valuenow': exakt ? p : null, 'aria-label': 'Fortschritt der Aktualisierung' },
            H('div', { class: 'updfuell' + (exakt ? '' : ' unbestimmt'), style: { width: exakt ? p + '%' : '' } }));
          var reihe = PHASEN[i.phase] || i.phase;
          oben.appendChild(H('div', { class: 'updfortschritt', 'aria-live': 'polite' },
            H('div', { class: 'updkopf' }, H('b', { text: reihe }), H('span', { text: exakt ? p + ' % (' + bytesText(i.geladen) + ' von ' + bytesText(i.gesamt) + ')' : '' })),
            spur, H('div', { class: 'muted', text: i.text })));
          if (serverWeg) oben.appendChild(H('div', { class: 'muted', style: { marginTop: '6px' }, text: 'Der Server startet neu. Diese Seite lädt sich neu, sobald er antwortet.' }));
        }

        var aktionen = H('div', { class: 'aktionen', style: { marginTop: '14px' } });
        var pruefBtn = H('button', { class: 'btn', type: 'button', text: s.pruefungLaeuft ? 'Suche läuft …' : 'Jetzt nach Updates suchen' });
        pruefBtn.disabled = s.pruefungLaeuft || i.laeuft;
        pruefBtn.addEventListener('click', function () {
          pruefBtn.disabled = true; pruefBtn.textContent = 'Suche läuft …'; leeren(meldung);
          api('/api/update/pruefen', { method: 'POST', body: {} }).then(function (r) { s = r; updateHinweisSetzen(s); baueOben(); if (!s.verfuegbar) leeren(meldung).appendChild(meldungBox('ok', 'Es läuft die neueste Version (' + s.version + ').')); })
            .catch(function (er) { leeren(meldung).appendChild(meldungBox('fehler', er.message)); return api('/api/update').then(function (r) { s = r; baueOben(); }).catch(function () { }); });
        });
        aktionen.appendChild(pruefBtn);
        if (s.verfuegbar && n) {
          var inst = H('button', { class: 'btn primary', type: 'button', text: 'Version ' + n.version + ' installieren' });
          inst.disabled = !s.installierbar || i.laeuft;
          inst.addEventListener('click', function () {
            if (!window.confirm('Version ' + n.version + ' installieren?\n\nDer Server lädt das Paket, prüft es und startet danach neu. Die Seite ist dabei kurz nicht erreichbar. Die bisherige Version bleibt als Sicherung erhalten.')) return;
            inst.disabled = true; leeren(meldung);
            api('/api/update/installieren', { method: 'POST', body: {} }).then(function (r) { s = r; baueOben(); verfolge(); })
              .catch(function (er) { inst.disabled = false; leeren(meldung).appendChild(meldungBox('fehler', er.message)); });
          });
          aktionen.appendChild(inst);
        }
        aktionen.appendChild(meldung);
        oben.appendChild(aktionen);
      }

      // Fortschritt abfragen, solange eine Aktualisierung laeuft; nach dem Neustart die Seite neu laden
      function verfolge() {
        stopp(); gestoppt = false;
        var versuche = 0;
        (function runde() {
          if (gestoppt) return;
          api('/api/update', { ohneLogin: true, auto: true }).then(function (r) {
            if (gestoppt) return;
            if (serverWeg || r.version !== vorherVersion) {
              if (r.version !== vorherVersion) { location.reload(); return; }
              s = r; serverWeg = false; baueOben();
              leeren(meldung).appendChild(meldungBox('fehler', 'Der Server läuft wieder, aber noch in Version ' + r.version + '. Die Aktualisierung wurde nicht übernommen (Protokoll des Servers prüfen).'));
              return;
            }
            s = r; baueOben();
            if (r.installation.laeuft) timer = setTimeout(runde, r.installation.phase === 'laden' ? 400 : 1000);
          }).catch(function (er) {
            if (gestoppt) return;
            // Sitzung weg (Server neu gestartet): neu laden zeigt die Anmeldung bzw. die neue Version
            if (er.status === 401 || er.status === 403) { location.reload(); return; }
            serverWeg = true; versuche++;
            if (versuche > 120) { leeren(meldung).appendChild(meldungBox('fehler', 'Der Server antwortet nicht mehr. Bitte den Dienst auf dem Server prüfen.')); baueOben(); return; }
            baueOben();
            timer = setTimeout(runde, 2000);
          });
        })();
      }

      // ----- Einstellungen -----
      var repo = H('input', { type: 'text', value: s.repo, maxlength: 200, autocomplete: 'off', spellcheck: false, placeholder: s.standardRepo, style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Repository', repo, 'Besitzer/Name des GitHub-Repositorys, in dem die Releases liegen. Vorgabe: ' + s.standardRepo + '.'));
      var token = H('input', { type: 'password', autocomplete: 'new-password', spellcheck: false, placeholder: s.tokenGesetzt ? 'Gespeichert (leer lassen = unverändert)' : 'Nur bei privatem Repository nötig', style: { width: '100%', maxWidth: '360px' } });
      var tokenWeg = H('input', { type: 'checkbox' });
      form.appendChild(feld('API-Token', H('div', null, token, s.tokenGesetzt ? H('label', { class: 'zeile', style: { marginTop: '6px' } }, tokenWeg, 'Gespeicherten Token löschen') : null),
        'Ein GitHub-Token mit Leserechten auf das Repository (feingranular: „Contents: Read-only“, klassisch: „repo“). Er wird geschützt auf dem Server gespeichert, nie an den Browser gesendet und nur an api.github.com übermittelt. Mit Token ist auch das Abfragelimit von GitHub höher.'));
      var proxy = H('input', { type: 'text', value: s.proxy, maxlength: 200, autocomplete: 'off', spellcheck: false, placeholder: 'http://proxy.example.org:3128', style: { width: '100%', maxWidth: '360px' } });
      form.appendChild(feld('Proxy', proxy, 'Leer: Einstellung des Servers (Umgebungsvariablen HTTPS_PROXY u. a.). „direkt“: ohne Proxy. Sonst http://Server:Port (ohne Benutzer und Kennwort).'));
      var auto = H('input', { type: 'checkbox' }); auto.checked = !!s.auto;
      form.appendChild(feld('Automatische Suche', H('label', { class: 'zeile' }, auto, 'Einmal täglich nach Updates suchen (beim Öffnen der Seite)'), 'Installiert wird nie von selbst, nur nach Bestätigung hier.'));
      var fmeld = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, fmeld));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var body = { repo: repo.value.trim(), proxy: proxy.value.trim(), auto: auto.checked };
        if (token.value.trim()) body.token = token.value.trim();
        if (tokenWeg.checked) body.tokenLoeschen = true;
        speichern.disabled = true; leeren(fmeld);
        api('/api/update', { method: 'PUT', body: body }).then(function (r) {
          s = r; updateHinweisSetzen(s); token.value = ''; tokenWeg.checked = false;
          token.placeholder = s.tokenGesetzt ? 'Gespeichert (leer lassen = unverändert)' : 'Nur bei privatem Repository nötig';
          baueOben(); fmeld.appendChild(meldungBox('ok', 'Gespeichert. Mit „Jetzt nach Updates suchen“ lässt sich die Verbindung prüfen.'));
        }).catch(function (er) { fmeld.appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });

      baueOben();
      if (s.installation.laeuft) verfolge();
      else if (s.auto && (s.pruefungLaeuft || !s.geprueft)) {
        // Die automatische Suche laeuft im Hintergrund: kurz danach den Stand holen
        setTimeout(function () { if (gestoppt || !document.body.contains(host)) return; api('/api/update', { auto: true }).then(function (r) { if (gestoppt) return; s = r; updateHinweisSetzen(s); baueOben(); }).catch(function () { }); }, 4000);
      }
    });
  }

  // ---------- Einstellungen > HTTPS ----------
  function uploadKnopf(art, ziel, accept, meldung) {
    var datei = H('input', { type: 'file', accept: accept, style: { display: 'none' }, tabindex: '-1' });
    var knopf = H('button', { class: 'btn', type: 'button', text: 'Datei hochladen …', onclick: function () { datei.click(); } });
    datei.addEventListener('change', function () {
      var f = datei.files && datei.files[0];
      if (!f) return;
      leeren(meldung);
      if (f.size > 170000) { meldung.appendChild(meldungBox('fehler', 'Die Datei ist zu groß (höchstens 170 KB).')); datei.value = ''; return; }
      var rd = new FileReader();
      rd.onload = function () {
        var buf = new Uint8Array(rd.result), bin = '';
        for (var i = 0; i < buf.length; i++) bin += String.fromCharCode(buf[i]);
        knopf.disabled = true;
        api('/api/https/datei', { method: 'POST', body: { art: art, daten: btoa(bin) } })
          .then(function (r) { ziel.value = r.pfad; meldung.appendChild(meldungBox('ok', 'Hochgeladen und auf dem Server abgelegt: ' + r.pfad + ' (' + r.groesse + ' Bytes). Zum Übernehmen unten speichern.')); })
          .catch(function (er) { meldung.appendChild(meldungBox('fehler', er.message)); })
          .then(function () { knopf.disabled = false; datei.value = ''; });
      };
      rd.readAsArrayBuffer(f);
    });
    return H('span', null, knopf, datei);
  }

  function zertTabelle(z) {
    var rows = [
      ['Name', z.name || '-'], ['Antragsteller', z.betreff || '-'], ['Aussteller', z.aussteller || '-'], ['Fingerabdruck', z.fingerabdruck || '-'],
      ['Gültig von', zeitDe(z.gueltigAb)], ['Gültig bis', zeitDe(z.gueltigBis) + (z.tageRest >= 0 ? ' (noch ' + z.tageRest + (z.tageRest === 1 ? ' Tag)' : ' Tage)') : ' (abgelaufen)')],
      ['Namen im Zertifikat', (z.dnsNamen && z.dnsNamen.length) ? z.dnsNamen.join(', ') : '(keine)'],
      ['Zertifikatquelle', z.imComputerspeicher ? 'Computerspeicher (Windows)' : 'Dateien']
    ];
    return einfacheTabelle(['Eigenschaft', 'Wert'], rows);
  }
  function hinweisListe(hinweise) {
    var box = H('div');
    (hinweise || []).forEach(function (h) {
      box.appendChild(h.stufe === 'fehler' ? meldungBox('fehler', h.text) : H('div', { class: 'banner warn', style: { marginTop: '8px', marginBottom: 0 }, text: h.text }));
    });
    return box;
  }

  function tabHttps(host) {
    return api('/api/https').then(function (d) {
      var e = d.einstellungen, el = {};
      var oben = H('div');

      // ----- Status und Hinweis zum Binden (wird nach dem Speichern neu aufgebaut) -----
      function baueOben(dd) {
        var s = dd.status, z = s.zertifikat, rows = [];
        var betrieb;
        if (s.abgeschaltet) betrieb = badge('warnung', 'Abgeschaltet durch ' + s.abgeschaltet);
        else if (!s.gewuenscht) betrieb = badge('inaktiv', 'Ausgeschaltet');
        else if (s.aktiv) betrieb = badge('ok', 'Aktiv');
        else betrieb = badge('fehler', 'Nicht aktiv, der Server nutzt HTTP');
        rows.push(['Diese Seite', location.protocol === 'https:' ? badge('ok', 'HTTPS (verschlüsselt)') : badge('warnung', 'HTTP (unverschlüsselt)')]);
        rows.push(['HTTPS im laufenden Server', betrieb]);
        if (s.aktiv) {
          var adr = 'https://' + location.hostname + (s.port === 443 ? '' : ':' + s.port) + '/';
          rows.push(['Adresse', H('a', { href: adr, text: adr })]);
        }
        if (s.gewuenscht && z) {
          rows.push(['Zertifikat', z.name + ' (' + s.quelle + ')']);
          rows.push(['Fingerabdruck', z.fingerabdruck]);
          rows.push(['Gültig bis', zeitDe(z.gueltigBis) + (z.tageRest >= 0 ? ' (noch ' + z.tageRest + (z.tageRest === 1 ? ' Tag)' : ' Tage)') : ' (abgelaufen)')]);
        }
        rows.push(['Laufzeit', dd.laufzeit]);
        var inhalt = H('div', null, einfacheTabelle(['Eigenschaft', 'Wert'], rows));
        if (s.fehler) inhalt.appendChild(H('div', { style: { marginTop: '10px' } }, meldungBox('fehler', s.fehler)));
        if (s.gewuenscht && !s.aktiv && s.verbindungFehler) inhalt.appendChild(H('div', { style: { marginTop: '10px' } }, meldungBox('fehler', 'HTTPS antwortet nicht: ' + s.verbindungFehler)));
        if (s.hinweis) inhalt.appendChild(H('div', { class: 'banner warn', style: { marginTop: '10px', marginBottom: 0 }, text: s.hinweis }));
        if (s.hinweise && s.hinweise.length) inhalt.appendChild(hinweisListe(s.hinweise));
        if (!s.entspricht) inhalt.appendChild(H('div', { class: 'banner warn', style: { marginTop: '10px', marginBottom: 0 }, text: 'Die gespeicherten Einstellungen sind noch nicht in Betrieb. Sie gelten nach einem Neustart des Servers (Dienst beenden und starten).' }));
        var teile = [];
        if (!dd.verbindungSicher && location.hostname !== 'localhost' && location.hostname !== '127.0.0.1') {
          teile.push(H('div', { class: 'banner warn' }, H('b', { text: 'Diese Seite wurde unverschlüsselt geladen. ' }), 'Kennwörter und Dateien, die Sie hier eingeben, gehen bis zur Einrichtung von HTTPS unverschlüsselt über das Netz. Private Schlüssel werden deshalb nur über HTTPS oder von diesem Server selbst hochgeladen. Eine PFX-Datei ist durch ihr Kennwort geschützt.'));
        }
        teile.push(card('Status', null, inhalt));
        var box = H('div');
        teile.forEach(function (t, i) { var w = H('div', { style: i ? { marginTop: '16px' } : null }, t); box.appendChild(w); });
        return box;
      }
      oben.appendChild(baueOben(d));
      host.appendChild(oben);

      // ----- Einstellungen -----
      var form = H('form', { class: 'formular' });
      var quelle = auswahl([['aus', 'Aus (nur HTTP)'], ['computer', 'Windows-Computerzertifikat'], ['datei', 'Zertifikatsdateien (PFX oder PEM)']], e.modus);
      form.appendChild(feld('Zertifikat', quelle, 'Woher das Zertifikat für HTTPS kommt.'));

      var einstBox = H('div');
      var port = eingabe('number', e.port, { min: 1, max: 65535, style: { width: '120px' } });
      einstBox.appendChild(feld('HTTPS-Port', port, 'Muss sich vom Port für HTTP unterscheiden (aktuell ' + d.httpPort + '). Üblich: 8443 oder 443. Wird erst nach einem Neustart des Servers wirksam.'));
      var http = auswahl([['umleiten', 'Auf HTTPS umleiten (empfohlen)'], ['parallel', 'HTTP und HTTPS parallel'], ['aus', 'HTTP abweisen (nur HTTPS)']], e.http);
      einstBox.appendChild(feld('HTTP-Zugriff', http, 'Gilt nur, solange HTTPS tatsächlich antwortet. Zugriffe vom Server selbst über http://localhost bleiben immer möglich.'));
      form.appendChild(einstBox);

      // Computerzertifikat
      var computerBox = H('div');
      var compSel = H('select');
      var compDetail = H('div', { style: { marginTop: '8px' } });
      var certs = d.computerZertifikate || [];
      function fuelleCerts(liste, wert) {
        certs = liste;
        leeren(compSel);
        var opt = [['', '(bitte wählen)']];
        liste.forEach(function (c) { opt.push([c.fingerabdruck, c.name + ' (bis ' + c.gueltigBisText + ')' + (c.abgelaufen ? ' - abgelaufen' : '') + (!c.serverAuth ? ' - keine Serverauthentifizierung' : '')]); });
        if (wert && !opt.some(function (o) { return o[0] === wert; })) opt.push([wert, wert + ' (nicht vorhanden)']);
        opt.forEach(function (o) { compSel.appendChild(H('option', { value: o[0], text: o[1] })); });
        compSel.value = wert || '';
        zeigeDetail();
      }
      function zeigeDetail() {
        leeren(compDetail);
        var c = certs.filter(function (x) { return x.fingerabdruck === compSel.value; })[0];
        if (c) { compDetail.appendChild(zertTabelle(c)); compDetail.appendChild(hinweisListe(hinweiseFuer(c))); }
      }
      function hinweiseFuer(c) {
        var h = [];
        if (c.abgelaufen) h.push({ stufe: 'fehler', text: 'Das Zertifikat ist abgelaufen.' });
        else if (c.nochNichtGueltig) h.push({ stufe: 'fehler', text: 'Das Zertifikat ist noch nicht gültig.' });
        else if (c.tageRest < 30) h.push({ stufe: 'warnung', text: 'Das Zertifikat läuft in ' + c.tageRest + ' Tagen ab.' });
        if (!c.serverAuth) h.push({ stufe: 'warnung', text: 'Das Zertifikat ist nicht für die Serverauthentifizierung vorgesehen.' });
        if (c.selbstsigniert) h.push({ stufe: 'warnung', text: 'Das Zertifikat ist selbst signiert. Browser warnen, bis es auf den Arbeitsplätzen als vertrauenswürdig eingetragen ist.' });
        return h;
      }
      compSel.addEventListener('change', zeigeDetail);
      var neuLaden = H('button', { class: 'btn', type: 'button', text: 'Liste aktualisieren', onclick: function () {
        api('/api/https').then(function (dd) { fuelleCerts(dd.computerZertifikate || [], compSel.value); }).catch(function (er) { leeren(compMsg).appendChild(meldungBox('fehler', er.message)); });
      } });
      var compMsg = H('div', { style: { marginTop: '8px' } });
      if (d.computerListeFehler) compMsg.appendChild(meldungBox('fehler', 'Die Zertifikate des Computers konnten nicht gelesen werden: ' + d.computerListeFehler));
      computerBox.appendChild(feld('Computerzertifikat', H('div', null, H('div', { class: 'aktionen' }, compSel, neuLaden), compDetail, compMsg),
        'Zertifikate mit privatem Schlüssel aus „Zertifikate (Lokaler Computer) > Eigene Zertifikate“ (certlm.msc). Wird ein Zertifikat mit gleichem Antragsteller erneuert, findet der Server das neue beim Start selbst.'));
      form.appendChild(computerBox);
      fuelleCerts(certs, e.fingerabdruck);

      // Zertifikatsdateien
      var dateiBox = H('div');
      var typ = auswahl([['pfx', 'PFX-Datei (.pfx, .p12) mit Kennwort'], ['pem', 'PEM-Dateien (Zertifikat und privater Schlüssel)']], e.dateiTyp);
      dateiBox.appendChild(feld('Dateiart', typ));
      var dateiMsg = H('div', { style: { marginTop: '8px' } });
      var pfxBox = H('div'), pemBox = H('div');
      var pfxPfad = eingabe('text', e.pfxDatei, { placeholder: 'C:\\Zertifikate\\server.pfx', style: { width: '100%', maxWidth: '420px' } });
      pfxBox.appendChild(feld('PFX-Datei', H('div', { class: 'aktionen' }, pfxPfad, uploadKnopf('pfx', pfxPfad, '.pfx,.p12', dateiMsg)),
        'Pfad auf dem Server (das Konto des Servers braucht Leserechte) oder eine Datei hochladen; sie landet im Ordner „zertifikate“ neben dem Server.'));
      var pfxPw = H('input', { type: 'password', autocomplete: 'new-password', style: { width: '100%', maxWidth: '420px' } });
      var pfxLoesch = checkbox(false, 'Gespeichertes Kennwort löschen');
      var pfxLoeschZeile = H('div', { style: { marginTop: '6px' } }, pfxLoesch.label);
      function zeigeKennwortStatus(gesetzt) {
        pfxPw.placeholder = gesetzt ? 'Gespeichert (leer lassen = unverändert)' : 'Kennwort der PFX-Datei (leer, wenn keines)';
        pfxLoeschZeile.style.display = gesetzt ? '' : 'none';
        pfxLoesch.box.checked = false;
      }
      zeigeKennwortStatus(e.pfxKennwortGesetzt);
      pfxBox.appendChild(feld('Kennwort', H('div', null, pfxPw, pfxLoeschZeile),
        'Wird verschlüsselt in der Datenbank gespeichert (nur mit dem Konto des Servers lesbar) und nie an den Browser gesendet.'));
      var pemZ = eingabe('text', e.pemZertifikat, { placeholder: 'C:\\Zertifikate\\server.pem', style: { width: '100%', maxWidth: '420px' } });
      var pemK = eingabe('text', e.pemSchluessel, { placeholder: 'C:\\Zertifikate\\server.key', style: { width: '100%', maxWidth: '420px' } });
      pemBox.appendChild(feld('Zertifikat (PEM)', H('div', { class: 'aktionen' }, pemZ, uploadKnopf('zertifikat', pemZ, '.pem,.crt,.cer', dateiMsg)),
        'Enthält die Datei mehrere Zertifikate (fullchain.pem), sendet der Server die ganze Kette mit.'));
      pemBox.appendChild(feld('Privater Schlüssel (PEM)', H('div', { class: 'aktionen' }, pemK, uploadKnopf('schluessel', pemK, '.key,.pem', dateiMsg)),
        'Leer lassen, wenn der Schlüssel in der Zertifikatsdatei steht. Unterstützt werden unverschlüsselte RSA-Schlüssel, für andere Schlüsselarten bitte PFX verwenden.'));
      dateiBox.appendChild(pfxBox);
      dateiBox.appendChild(pemBox);
      dateiBox.appendChild(dateiMsg);
      form.appendChild(dateiBox);

      function schalte() {
        var m = quelle.value;
        computerBox.style.display = m === 'computer' ? '' : 'none';
        dateiBox.style.display = m === 'datei' ? '' : 'none';
        einstBox.style.display = m === 'aus' ? 'none' : '';
        pfxBox.style.display = typ.value === 'pfx' ? '' : 'none';
        pemBox.style.display = typ.value === 'pem' ? '' : 'none';
      }
      quelle.addEventListener('change', schalte);
      typ.addEventListener('change', schalte);
      schalte();

      function sammle() {
        var b = { modus: quelle.value, port: port.value, http: http.value, fingerabdruck: compSel.value, dateiTyp: typ.value, pfxDatei: pfxPfad.value, pemZertifikat: pemZ.value, pemSchluessel: pemK.value };
        if (pfxPw.value) b.pfxKennwort = pfxPw.value;
        if (pfxLoesch.box.checked) b.pfxKennwortLoeschen = true;
        return b;
      }

      var pruefMsg = H('div', { style: { marginTop: '12px' } });
      var msg = H('div');
      var pruefen = H('button', { class: 'btn', type: 'button', text: 'Zertifikat prüfen', onclick: function () {
        leeren(pruefMsg); pruefen.disabled = true;
        api('/api/https/pruefen', { method: 'POST', body: sammle() }).then(function (r) {
          pruefMsg.appendChild(meldungBox('ok', r.meldung));
          if (r.zertifikat) { pruefMsg.appendChild(H('div', { style: { marginTop: '8px' } }, zertTabelle(r.zertifikat))); pruefMsg.appendChild(hinweisListe(r.hinweise)); }
        }).catch(function (er) { pruefMsg.appendChild(meldungBox('fehler', er.message)); }).then(function () { pruefen.disabled = false; });
      } });
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, pruefen, speichern, msg));
      form.appendChild(pruefMsg);
      form.addEventListener('submit', function (ev) {
        ev.preventDefault();
        leeren(msg); leeren(pruefMsg); speichern.disabled = true;
        api('/api/https', { method: 'PUT', body: sammle() }).then(function (r) {
          pfxPw.value = ''; zeigeKennwortStatus(r.einstellungen.pfxKennwortGesetzt);
          leeren(oben).appendChild(baueOben(r));
          msg.appendChild(meldungBox('ok', 'Gespeichert.' + (r.neustartNoetig ? ' Die Änderungen gelten nach einem Neustart des Servers.' : '')));
        }).catch(function (er) { msg.appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(card('Einstellungen', 'Das Zertifikat wird vor dem Speichern geprüft (Gültigkeit, privater Schlüssel).', form));
    });
  }

  // ----- Zaehlerzuordnung -----
  function tabZaehler(host) {
    return api('/api/zuordnung').then(function (d) {
      var geaendert = {};
      var modell = {};
      d.zaehler.forEach(function (z) { modell[z.id] = z.metriken.slice(); });
      host.appendChild(H('div', { class: 'banner' }, H('b', { text: 'So wird gerechnet. ' }),
        'Die Geräte liefern kumulative Zählerstände. Die Seitenzahl eines Zeitraums ist die Differenz der Stände, Rücksetzungen werden nicht mitgezählt. Ordnen Sie jedem Zähler die Kennzahlen zu, in die er einfließen soll. ',
        'Für „Gesamt“ genau einen Zähler wählen, der alle Seiten zählt (nicht zusätzlich Farbe und Schwarzweiß). Mehrere Zähler derselben Kennzahl werden addiert. Mit „Vorschlag“ markierte Zähler wurden automatisch zugeordnet und sollten einmal geprüft werden.'));
      var cols = [
        { k: 'hersteller', t: 'Hersteller', v: function (z) { return z.hersteller; } },
        { k: 'kennung', t: 'Kennung', v: function (z) { return z.kennung; } },
        { k: 'name', t: 'Zähler', v: function (z) { return z.name; }, r: function (z) { return H('span', null, z.name || '-', z.automatisch ? [' ', badge('warnung', 'Vorschlag')] : null); } },
        { k: 'wert', t: 'Höchster Stand', num: true, suche: false, v: function (z) { return z.wert; }, r: function (z) { return fmt(z.wert); } }
      ];
      d.metriken.forEach(function (m) {
        cols.push({ k: 'm_' + m.schluessel, t: m.name, suche: false, nosort: true, r: function (z) {
          var cb = H('input', { type: 'checkbox', 'aria-label': m.name + ': ' + z.name });
          cb.checked = modell[z.id].indexOf(m.schluessel) >= 0;
          cb.addEventListener('change', function () {
            var l = modell[z.id], i = l.indexOf(m.schluessel);
            if (cb.checked && i < 0) l.push(m.schluessel);
            if (!cb.checked && i >= 0) l.splice(i, 1);
            geaendert[z.id] = true;
            speichern.disabled = false;
            info.textContent = Object.keys(geaendert).length + ' geändert';
          });
          return cb;
        } });
      });
      var msg = H('div'), info = H('span', { class: 'muted' });
      var speichern = H('button', { class: 'btn primary', type: 'button', text: 'Zuordnung speichern', disabled: true, onclick: function () {
        var eintraege = Object.keys(geaendert).map(function (id) { return { id: Number(id), metriken: modell[id] }; });
        speichern.disabled = true;
        api('/api/zuordnung', { method: 'PUT', body: { eintraege: eintraege } }).then(function () {
          geaendert = {}; info.textContent = ''; leeren(msg).appendChild(meldungBox('ok', 'Gespeichert. Die Auswertungen verwenden die neue Zuordnung sofort.'));
        }).catch(function (er) { speichern.disabled = false; leeren(msg).appendChild(meldungBox('fehler', er.message)); });
      } });
      host.appendChild(card('Zähler der Geräte', d.zaehler.length + ' Zählertypen', tabelle(cols, d.zaehler, { suche: 'Zähler suchen', max: 300, leer: 'Es sind noch keine Zähler vorhanden. Sobald Geräte abgefragt wurden (Einstellungen > Geräte verwalten), erscheinen sie hier.' })));
      host.appendChild(H('div', { class: 'aktionen', style: { marginTop: '12px' } }, speichern, info, msg));
    });
  }

  // ----- Berichte -----
  function tabBerichte(host) {
    return api('/api/berichte').then(function (d) {
      var kopf = H('div', { class: 'aktionen', style: { marginBottom: '12px' } },
        H('button', { class: 'btn primary', type: 'button', text: 'Neuer Bericht', onclick: function () { berichtDialog(null, d.optionen); } }),
        H('button', { class: 'btn', type: 'button', text: 'Neuer Benutzerbericht', title: 'Bericht über die Druckaufträge je Benutzer (Erfassung auf dem Druckserver)', onclick: function () { berichtDialog(null, d.optionen, 'benutzer'); } }),
        state.meta.mailEingerichtet ? null : H('span', { class: 'muted' }, 'Der E-Mail-Versand ist noch nicht eingerichtet. ', H('a', { href: '#/einstellungen/email', text: 'SMTP einrichten' })));
      host.appendChild(kopf);
      d.optionen.standorte = arr(d.standorte);
      d.optionen.geraete = arr(d.geraeteListe);
      if (!d.berichte.length) { host.appendChild(card('Berichte', null, H('div', { class: 'leer', text: 'Es sind noch keine Berichte angelegt. Ein Bericht wird zu einem festen Wochentag und einer Uhrzeit per E-Mail versendet und lässt sich jederzeit mit „Jetzt senden“ sofort verschicken.' }))); standortMailKarte(host, d); return; }
      var zr = {}; d.optionen.zeitraeume.forEach(function (x) { zr[x.schluessel] = x.name; });
      var wt = {}; d.optionen.wochentage.forEach(function (x) { wt[x.schluessel] = x.name; });
      var cols = [
        { k: 'name', t: 'Bericht', v: function (b) { return b.name; }, r: function (b) { return H('div', null, H('b', { text: b.name }), H('div', { class: 'muted', style: { fontSize: '12px' }, text: b.empfaenger }), b.jeStandort ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'und je Standort an die Empfänger der Standorte' }) : null, arr(b.geraete).length ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'nur ' + arr(b.geraete).length + (arr(b.geraete).length === 1 ? ' ausgewähltes Gerät' : ' ausgewählte Geräte') }) : null); } },
        { k: 'plan', t: 'Zeitplan', suche: false, nosort: true, r: function (b) { return H('div', null, 'Jeden ' + wt[b.wochentag] + ', ' + b.uhrzeit + ' Uhr', H('div', { class: 'muted', style: { fontSize: '12px' }, text: zr[b.zeitraum] || b.zeitraum })); } },
        { k: 'aktiv', t: 'Status', suche: false, v: function (b) { return b.aktiv ? 1 : 0; }, r: function (b) { return b.aktiv ? badge('ok', 'Aktiv') : badge('inaktiv', 'Pausiert'); } },
        { k: 'naechster', t: 'Nächster Versand', suche: false, v: function (b) { return b.naechsterTermin; }, r: function (b) { return b.aktiv && b.naechsterTermin ? zeitDe(b.naechsterTermin) : '-'; } },
        { k: 'letzter', t: 'Letzter Lauf', suche: false, v: function (b) { return b.letzterLauf; }, r: function (b) {
          if (!b.letzterLauf) return H('span', { class: 'muted', text: '-' });
          return H('div', null, zeitDe(b.letzterLauf) + ' ', b.letzterStatus === 'ok' ? badge('ok', 'Gesendet') : b.letzterStatus === 'fehler' ? badge('fehler', 'Fehler') : badge('warnung', b.letzterStatus || '?'),
            b.letzteMeldung && b.letzterStatus !== 'ok' ? H('div', { class: 'muted', style: { fontSize: '12px', maxWidth: '320px' }, text: b.letzteMeldung }) : null);
        } },
        { k: 'akt', t: '', suche: false, nosort: true, r: function (b) {
          return H('div', { class: 'aktionen' },
            H('button', { class: 'btn klein', type: 'button', text: 'Bearbeiten', onclick: function () { berichtDialog(b, d.optionen); } }),
            H('button', { class: 'btn klein', type: 'button', text: 'Jetzt senden', onclick: function () { sendeBericht(b, false); } }),
            H('button', { class: 'btn klein', type: 'button', text: 'Test…', onclick: function () { sendeBericht(b, true); } }),
            H('button', { class: 'btn klein', type: 'button', text: 'Verlauf', onclick: function () { laeufeDialog(b); } }),
            H('button', { class: 'btn klein gefahr', type: 'button', text: 'Löschen', onclick: function () {
              if (!confirm('Bericht „' + b.name + '“ löschen?')) return;
              api('/api/berichte/' + b.id, { method: 'DELETE', body: {} }).then(function () { render(); }).catch(function (e) { alert(e.message); });
            } }));
        } }
      ];
      host.appendChild(card('Wöchentliche Berichte', d.berichte.length + (d.berichte.length === 1 ? ' Bericht' : ' Berichte') + '. Der Server prüft den Zeitplan jede halbe Minute.', tabelle(cols, d.berichte, { sort: { k: 'name', dir: 'asc' } })));
      standortMailKarte(host, d);
    });
  }

  // Karte "Empfänger je Standort": zusätzliche Adressen je Standort für Berichte mit der Option "je Standort"
  function standortMailKarte(host, d) {
    var standorte = arr(d.standorte);
    var mit = standorte.filter(function (sc) { return sc.empfaenger; }).length;
    var nutzen = d.berichte.filter(function (b) { return b.jeStandort; }).length;
    var cols = [
      { k: 'name', t: 'Standort', v: function (sc) { return sc.name + ' ' + sc.nummer; }, r: function (sc) { return H('div', null, sc.name, H('span', { class: 'muted', style: { fontSize: '12px' }, text: ' ' + sc.nummer })); } },
      { k: 'geraete', t: 'Geräte', num: true, suche: false, v: function (sc) { return sc.geraete; } },
      { k: 'empfaenger', t: 'Empfänger der Standortberichte', v: function (sc) { return sc.empfaenger; }, r: function (sc) { return sc.empfaenger ? sc.empfaenger : H('span', { class: 'muted', text: 'keine (dieser Standort bekommt keinen eigenen Bericht)' }); } },
      { k: 'akt', t: '', suche: false, nosort: true, r: function (sc) { return H('button', { class: 'btn klein', type: 'button', text: 'Empfänger …', onclick: function () { standortMailDialog(sc); } }); } }
    ];
    var body = H('div', null,
      H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Ein Bericht mit der Option „Zusätzlich je Standort senden“ geht als Gesamtbericht an seine Empfänger und außerdem je Standort an die hier eingetragenen Adressen. Der Standortbericht enthält nur die Geräte dieses Standorts; Auswertungen der Benutzer sind darin nicht enthalten.' }),
      mit && !nutzen && d.berichte.length ? H('div', { class: 'banner' }, 'Noch kein Bericht nutzt die Option. Schalten Sie sie in einem Bericht unter „Bearbeiten“ ein.') : null,
      tabelle(cols, standorte, { sort: { k: 'name', dir: 'asc' }, suche: standorte.length > 8 ? 'Standort oder Adresse suchen' : null, max: 500, leer: 'Es sind noch keine Standorte angelegt (Einstellungen > Standorte).' }));
    host.appendChild(H('div', { class: 'grid', style: { marginTop: '14px' } }, card('Empfänger je Standort', mit + ' von ' + standorte.length + ' Standorten mit eigenen Empfängern', body)));
  }
  function standortMailDialog(sc) {
    var form = H('form', { class: 'formular', style: { maxWidth: 'none' } });
    var feldEmpf = textbereich(sc.empfaenger, 3, 'sekretariat@example.org; empfang@example.org');
    form.appendChild(feld('Empfänger', feldEmpf, 'Mehrere Adressen mit Semikolon, Komma oder Zeilenumbruch trennen. Leer: Dieser Standort bekommt keinen eigenen Bericht.'));
    var meld = H('div');
    form.appendChild(meld);
    var dlg;
    form.addEventListener('submit', function (e) {
      e.preventDefault(); leeren(meld);
      api('/api/berichte/standort', { method: 'PUT', body: { nummer: sc.nummer, empfaenger: feldEmpf.value } }).then(function () { dlg.close(); render(); })
        .catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); });
    });
    dlg = dialog('Berichtsempfänger: ' + sc.name, form, [
      H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }),
      H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () { form.requestSubmit(); } })]);
  }

  function dialog(titel, body, knoepfe) {
    var dlg = H('dialog', { 'aria-label': titel });
    var kopf = H('div', { class: 'dlg-kopf' }, H('h2', { text: titel }), H('button', { class: 'btn klein', type: 'button', text: 'Schließen', onclick: function () { dlg.close(); } }));
    dlg.appendChild(kopf);
    dlg.appendChild(H('div', { class: 'dlg-koerper' }, body));
    if (knoepfe && knoepfe.length) dlg.appendChild(H('div', { class: 'dlg-fuss' }, knoepfe));
    dlg.addEventListener('close', function () { if (dlg.parentNode) dlg.parentNode.removeChild(dlg); });
    document.body.appendChild(dlg);
    dlg.showModal();
    return dlg;
  }

  function sendeBericht(b, test) {
    function los(an) {
      var meld = H('div'), dlg = dialog('Bericht senden', H('div', null, 'Der Bericht wird erstellt und versendet. Das kann einige Sekunden dauern ...', H('div', { style: { marginTop: '10px' } }, meld)));
      api('/api/berichte/' + b.id + '/senden', { method: 'POST', body: an ? { an: an } : {} }).then(function (r) {
        leeren(meld).appendChild(meldungBox(r.ok ? 'ok' : 'fehler', r.meldung));
        if (state.route.path === '/einstellungen/berichte') { var alt = dlg; dlg.addEventListener('close', function () { render(); }); alt = null; }
      }).catch(function (e) { leeren(meld).appendChild(meldungBox('fehler', e.message)); });
    }
    if (!test) { if (confirm('Bericht „' + b.name + '“ jetzt an alle Empfänger senden?\n\n' + b.empfaenger + (b.jeStandort ? '\n\nZusätzlich je Standort an die Empfänger der Standorte.' : '') + (arr(b.geraete).length ? '\n\nNur für ' + arr(b.geraete).length + ' ausgewählte Geräte.' : ''))) los(''); return; }
    var an = H('input', { type: 'email', placeholder: 'adresse@example.com', style: { width: '100%' } });
    var dlg = dialog('Testbericht senden', H('div', null, H('p', { text: 'Der Bericht wird nur an diese Adresse gesendet, nicht an die Empfänger des Berichts.' }), an), [
      H('button', { class: 'btn primary', type: 'button', text: 'Senden', onclick: function () { if (!an.value) return; dlg.close(); los(an.value); } })
    ]);
  }

  function laeufeDialog(b) {
    var host = H('div', null, 'Lade ...');
    dialog('Verlauf: ' + b.name, host);
    api('/api/berichte/' + b.id + '/laeufe').then(function (r) {
      leeren(host);
      if (!r.laeufe.length) { host.appendChild(H('div', { class: 'leer', text: 'Noch keine Läufe.' })); return; }
      host.appendChild(einfacheTabelle(['Zeit', 'Ergebnis', 'Auslöser', 'Meldung'], r.laeufe.map(function (l) {
        return [zeitDe(l.gestartet), l.status === 'ok' ? badge('ok', 'Gesendet') : l.status === 'fehler' ? badge('fehler', 'Fehler') : badge('warnung', l.status), l.ausloeser === 'zeitplan' ? 'Zeitplan' : l.ausloeser === 'manuell' ? 'Manuell' : l.ausloeser || '', l.meldung || ''];
      })));
    }).catch(function (e) { leeren(host).appendChild(meldungBox('fehler', e.message)); });
  }

  // vorlage: 'benutzer' belegt einen neuen Bericht mit den Auswertungen der Druckaufträge je Benutzer vor
  function berichtDialog(b, opt, vorlage) {
    var neu = !b;
    b = b || { id: 0, name: '', aktiv: true, wochentag: 1, uhrzeit: '07:00', empfaenger: '', betreff: '', zeitraum: 'vorwoche', inhalt: ['kpi', 'verlauf', 'standorte', 'geraete', 'material', 'standortgeraete', 'fehler', 'offline'], csvAnhang: false, jeStandort: false };
    if (neu && vorlage === 'benutzer') { b.name = 'Benutzerbericht'; b.inhalt = ['benutzer_kpi', 'benutzer_verlauf', 'benutzer_top', 'benutzer_gruppen', 'benutzer_drucker']; }
    var f = {};
    var form = H('form', { class: 'formular', style: { maxWidth: 'none' } });
    f.name = H('input', { type: 'text', value: b.name, maxlength: 150, required: true, style: { width: '100%' } });
    form.appendChild(feld('Name', f.name));
    f.aktiv = H('input', { type: 'checkbox' }); f.aktiv.checked = !!b.aktiv;
    form.appendChild(feld('Aktiv', H('label', { class: 'zeile' }, f.aktiv, 'Bericht nach Zeitplan versenden')));
    f.wochentag = H('select');
    opt.wochentage.forEach(function (w) { f.wochentag.appendChild(H('option', { value: w.schluessel, text: w.name })); });
    f.wochentag.value = String(b.wochentag);
    f.uhrzeit = H('input', { type: 'time', value: b.uhrzeit, required: true });
    form.appendChild(feld('Zeitplan', H('div', { class: 'zeile' }, f.wochentag, f.uhrzeit, 'Uhr (Zeit des Servers)')));
    f.zeitraum = H('select');
    opt.zeitraeume.forEach(function (z) { f.zeitraum.appendChild(H('option', { value: z.schluessel, text: z.name })); });
    f.zeitraum.value = b.zeitraum;
    form.appendChild(feld('Berichtszeitraum', f.zeitraum, 'Bezieht sich auf den Zeitpunkt des Versands.'));
    f.empfaenger = H('textarea', { rows: 2, required: true, placeholder: 'name@example.com; weitere@example.com' }); f.empfaenger.value = b.empfaenger;
    form.appendChild(feld('Empfänger', f.empfaenger, 'Mehrere Adressen mit Semikolon, Komma oder Zeilenumbruch trennen.'));
    f.betreff = H('input', { type: 'text', value: b.betreff || '', maxlength: 250, placeholder: 'PrintStat: {name} ({von} - {bis})', style: { width: '100%' } });
    form.appendChild(feld('Betreff', f.betreff, 'Platzhalter: {name}, {von}, {bis}, {kw}. Leer = Standardbetreff.'));
    var inhalt = H('div'), gruppeGeraete = H('div', { class: 'checks' }), gruppeBenutzer = H('div', { class: 'checks' }); f.inhalt = [];
    opt.inhalt.forEach(function (i) {
      var id = nextId('in'), cb = H('input', { type: 'checkbox', id: id, value: i.schluessel }); cb.checked = b.inhalt.indexOf(i.schluessel) >= 0; f.inhalt.push(cb);
      (i.schluessel.indexOf('benutzer_') === 0 ? gruppeBenutzer : gruppeGeraete).appendChild(H('label', { for: id }, cb, i.name));
    });
    inhalt.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', margin: '0 0 4px' }, text: 'Geräte' }));
    inhalt.appendChild(gruppeGeraete);
    if (gruppeBenutzer.children.length) {
      inhalt.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', margin: '10px 0 4px' }, text: 'Benutzer (Druckaufträge je AD-Konto, personenbezogen: nur an berechtigte Empfänger senden)' }));
      inhalt.appendChild(gruppeBenutzer);
    }
    form.appendChild(H('div', { class: 'feld' }, H('label', { text: 'Inhalt' }), inhalt));
    f.csv = H('input', { type: 'checkbox' }); f.csv.checked = !!b.csvAnhang;
    form.appendChild(feld('Anhang', H('label', { class: 'zeile' }, f.csv, 'CSV-Dateien (Geräte, Benutzer) anhängen')));
    // Geräte: alle oder nur ausgewählte (Bericht nur für bestimmte Drucker). Leere Auswahl = alle Geräte.
    var geraeteListe = arr(opt.geraete), gewaehlt = {}, gerZeilen = [], gruppen = [];
    arr(b.geraete).forEach(function (id) { gewaehlt[id] = true; });
    var gerFehlend = arr(b.geraete).filter(function (id) { return !geraeteListe.some(function (g) { return g.id === id; }); }).length;
    f.gerModus = H('select', { 'aria-label': 'Geräte des Berichts' }, H('option', { value: 'alle', text: 'Alle Geräte' }), H('option', { value: 'auswahl', text: 'Nur ausgewählte Geräte' }));
    f.gerModus.value = arr(b.geraete).length ? 'auswahl' : 'alle';
    f.gerSuche = H('input', { type: 'search', placeholder: 'Gerät, Standort oder Raum suchen', 'aria-label': 'Geräte suchen', style: { width: '100%' } });
    var gerInfo = H('div', { class: 'muted', style: { fontSize: '12px' } });
    var gerListeEl = H('div', { class: 'ger-auswahl' });
    var gerBox = H('div', { style: { marginTop: '8px', display: 'none' } });
    function gerIds() { return f.gerModus.value === 'auswahl' ? gerZeilen.filter(function (z) { return z.cb.checked; }).map(function (z) { return z.g.id; }) : []; }
    function gerFehler() { return f.gerModus.value === 'auswahl' && !gerIds().length ? 'Bitte mindestens ein Gerät auswählen oder „Alle Geräte“ wählen.' : ''; }
    function gerAktualisieren() {
      var n = gerZeilen.filter(function (z) { return z.cb.checked; }).length;
      gerInfo.textContent = n + ' von ' + gerZeilen.length + ' Geräten ausgewählt' + (gerFehlend ? ' - ' + gerFehlend + (gerFehlend === 1 ? ' gespeichertes Gerät existiert' : ' gespeicherte Geräte existieren') + ' nicht mehr und fällt beim Speichern weg' : '');
    }
    geraeteListe.forEach(function (g) {
      var name = g.standort || 'Ohne Standort';
      var gr = gruppen.length ? gruppen[gruppen.length - 1] : null;
      if (!gr || gr.name !== name) { gr = { name: name, kopf: null, zeilen: [] }; gruppen.push(gr); }
      var id = nextId('ger'), cb = H('input', { type: 'checkbox', id: id }); cb.checked = !!gewaehlt[g.id];
      cb.addEventListener('change', gerAktualisieren);
      var zusatz = [g.modell, g.raum ? 'Raum ' + g.raum : '', g.status === 'inaktiv' ? 'inaktiv' : ''].filter(Boolean).join(' · ');
      var zeile = H('label', { for: id, class: 'ger-zeile' }, cb, H('span', { text: g.name }), zusatz ? H('span', { class: 'muted', style: { fontSize: '12px' }, text: zusatz }) : null);
      var rec = { g: g, cb: cb, zeile: zeile, text: [g.name, g.standort, g.raum, g.modell].join(' ').toLowerCase() };
      gr.zeilen.push(rec); gerZeilen.push(rec);
    });
    gruppen.forEach(function (gr) {
      var knopf = H('button', { class: 'btn klein', type: 'button', text: 'Alle an/aus', title: 'Alle sichtbaren Geräte dieses Standorts wählen oder abwählen', onclick: function () {
        var sichtbar = gr.zeilen.filter(function (z) { return z.zeile.style.display !== 'none'; });
        var alleAn = sichtbar.length > 0 && sichtbar.every(function (z) { return z.cb.checked; });
        sichtbar.forEach(function (z) { z.cb.checked = !alleAn; });
        gerAktualisieren();
      } });
      gr.kopf = H('div', { class: 'ger-kopf' }, H('b', { text: gr.name }), knopf);
      gerListeEl.appendChild(gr.kopf);
      gr.zeilen.forEach(function (z) { gerListeEl.appendChild(z.zeile); });
    });
    if (!gerZeilen.length) gerListeEl.appendChild(H('div', { class: 'leer', text: 'Es sind noch keine Geräte angelegt.' }));
    f.gerSuche.addEventListener('input', function () {
      var q = f.gerSuche.value.trim().toLowerCase();
      gruppen.forEach(function (gr) {
        var sicht = 0;
        gr.zeilen.forEach(function (z) { var an = !q || z.text.indexOf(q) >= 0; z.zeile.style.display = an ? '' : 'none'; if (an) sicht++; });
        gr.kopf.style.display = sicht ? '' : 'none';
      });
    });
    function gerModusAnzeige() { gerBox.style.display = f.gerModus.value === 'auswahl' ? '' : 'none'; }
    f.gerModus.addEventListener('change', gerModusAnzeige);
    gerBox.appendChild(f.gerSuche);
    gerBox.appendChild(H('div', { class: 'aktionen', style: { margin: '6px 0' } },
      H('button', { class: 'btn klein', type: 'button', text: 'Alle sichtbaren wählen', onclick: function () { gerZeilen.forEach(function (z) { if (z.zeile.style.display !== 'none') z.cb.checked = true; }); gerAktualisieren(); } }),
      H('button', { class: 'btn klein', type: 'button', text: 'Auswahl leeren', onclick: function () { gerZeilen.forEach(function (z) { z.cb.checked = false; }); gerAktualisieren(); } }),
      gerInfo));
    gerBox.appendChild(gerListeEl);
    gerModusAnzeige(); gerAktualisieren();
    form.appendChild(feld('Geräte', H('div', null, f.gerModus, gerBox),
      'Bei „Nur ausgewählte Geräte“ enthält der Bericht ausschließlich diese Geräte, auch in den Auswertungen der Benutzer (dort zählen nur Druckaufträge über Drucker des Druckservers, die einem der gewählten Geräte zugeordnet sind). Mit der Option „je Standort“ bekommen nur Standorte einen Bericht, an denen eines der gewählten Geräte steht.'));
    // Zusätzlich je Standort an die Adressen der Standorte (Einstellungen > Berichte > Empfänger je Standort)
    var standorte = arr(opt.standorte), mitMail = standorte.filter(function (sc) { return sc.empfaenger; });
    f.jeStandort = H('input', { type: 'checkbox' }); f.jeStandort.checked = !!b.jeStandort;
    f.vorschauFuer = H('select', { 'aria-label': 'Vorschau für' });
    f.vorschauFuer.appendChild(H('option', { value: '', text: 'Gesamtbericht' }));
    standorte.forEach(function (sc) { f.vorschauFuer.appendChild(H('option', { value: sc.nummer, text: sc.name + (sc.empfaenger ? '' : ' (ohne Empfänger)') })); });
    form.appendChild(feld('Standorte', H('div', null,
      H('label', { class: 'zeile' }, f.jeStandort, 'Zusätzlich je Standort an die Empfänger des Standorts senden'),
      standorte.length ? H('div', { class: 'zeile', style: { marginTop: '6px' } }, 'Vorschau zeigt:', f.vorschauFuer) : null),
      'Jeder Standort mit eigenen Empfängern (' + mitMail.length + ' von ' + standorte.length + ') bekommt denselben Bericht nur mit seinen Geräten, ohne die Auswertungen der Benutzer. Die Empfänger oben erhalten weiter den Gesamtbericht.'));
    var meld = H('div'), vorschau = H('div');
    form.appendChild(meld);
    form.appendChild(vorschau);

    function daten() {
      return { id: b.id, name: f.name.value, aktiv: f.aktiv.checked, wochentag: Number(f.wochentag.value), uhrzeit: f.uhrzeit.value, zeitraum: f.zeitraum.value, empfaenger: f.empfaenger.value,
        betreff: f.betreff.value, inhalt: f.inhalt.filter(function (c) { return c.checked; }).map(function (c) { return c.value; }), csvAnhang: f.csv.checked, jeStandort: f.jeStandort.checked, geraete: gerIds() };
    }
    var dlg;
    var knopfVorschau = H('button', { class: 'btn', type: 'button', text: 'Vorschau', onclick: function () {
      leeren(meld); leeren(vorschau);
      var gf = gerFehler(); if (gf) { meld.appendChild(meldungBox('fehler', gf)); return; }
      knopfVorschau.disabled = true;
      var dv = daten();
      if (f.vorschauFuer.value) dv.standort = f.vorschauFuer.value;
      api('/api/berichte/vorschau', { method: 'POST', body: dv }).then(function (r) {
        var fr = H('iframe', { class: 'vorschau', sandbox: '', title: 'Vorschau des Berichts' });
        fr.srcdoc = r.html;
        vorschau.appendChild(H('div', { class: 'muted', style: { margin: '6px 0' }, text: 'Betreff: ' + r.betreff + (r.anhaenge.length ? ' - Anhänge: ' + r.anhaenge.join(', ') : '') }));
        vorschau.appendChild(fr);
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); }).then(function () { knopfVorschau.disabled = false; });
    } });
    var knopfSofort = H('button', { class: 'btn', type: 'button', text: 'Jetzt senden', onclick: function () {
      leeren(meld);
      if (form.reportValidity && !form.reportValidity()) return;
      var gf = gerFehler(); if (gf) { meld.appendChild(meldungBox('fehler', gf)); return; }
      var d0 = daten();
      if (!window.confirm('Bericht „' + d0.name + '“ jetzt an diese Empfänger senden?\n\n' + d0.empfaenger.trim() + (d0.jeStandort ? '\n\nZusätzlich je Standort an die Empfänger von ' + mitMail.length + ' Standorten.' : '') + (d0.geraete.length ? '\n\nNur für ' + d0.geraete.length + ' ausgewählte Geräte.' : '') + '\n\nDer Bericht wird dabei nicht gespeichert und der Zeitplan nicht verändert.')) return;
      knopfSofort.disabled = true;
      meld.appendChild(H('div', { class: 'muted', text: 'Der Bericht wird erstellt und versendet. Das kann einige Sekunden dauern ...' }));
      api('/api/berichte/sofort', { method: 'POST', body: d0 }).then(function (r) { leeren(meld).appendChild(meldungBox(r.ok ? 'ok' : 'fehler', r.meldung)); })
        .catch(function (e) { leeren(meld).appendChild(meldungBox('fehler', e.message)); }).then(function () { knopfSofort.disabled = false; });
    } });
    var knopfSpeichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
    form.addEventListener('submit', function (e) {
      e.preventDefault(); leeren(meld);
      var gf = gerFehler(); if (gf) { meld.appendChild(meldungBox('fehler', gf)); return; }
      knopfSpeichern.disabled = true;
      api('/api/berichte', { method: 'POST', body: daten() }).then(function () { dlg.close(); render(); })
        .catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); knopfSpeichern.disabled = false; });
    });
    dlg = dialog(neu ? 'Neuer Bericht' : 'Bericht bearbeiten', form, [knopfVorschau, knopfSofort, H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }), H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () { form.requestSubmit ? form.requestSubmit() : knopfSpeichern.click(); } })]);
  }

  // ---------- Abfrage: gemeinsame Hilfen ----------
  function arr(x) { return x === null || x === undefined ? [] : (Array.isArray(x) ? x : [x]); }
  function textListe(t, trenner) { return String(t || '').split(trenner || /[\r\n,;]+/).map(function (x) { return x.trim(); }).filter(Boolean); }
  function sek(ms) { return (ms / 1000).toFixed(1).replace('.', ','); }
  function eingabe(typ, wert, opt) {
    var el = H('input', Object.assign({ type: typ, autocomplete: 'off' }, opt || {}));
    if (wert !== null && wert !== undefined) el.value = wert;
    return el;
  }
  function textbereich(wert, zeilen, platzhalter) {
    var t = H('textarea', { rows: zeilen, spellcheck: 'false', placeholder: platzhalter || null, style: { width: '100%' } });
    t.value = wert || '';
    return t;
  }
  function checkbox(an, text) {
    var cb = H('input', { type: 'checkbox' }); cb.checked = !!an;
    return { box: cb, label: H('label', { class: 'zeile' }, cb, text) };
  }
  function auswahl(optionen, wert) {
    var s = H('select');
    var w = wert === null || wert === undefined ? '' : String(wert);
    var da = optionen.some(function (o) { return o[0] === w; });
    if (w !== '' && !da) optionen = optionen.concat([[w, w + ' (nicht vorhanden)']]);
    optionen.forEach(function (o) { s.appendChild(H('option', { value: o[0], text: o[1] })); });
    s.value = w;
    return s;
  }
  // Kleiner Dialog mit einem Eingabefeld (statt window.prompt)
  function kleinDialog(titel, text, control, okText, ok) {
    var meld = H('div', { style: { marginTop: '10px' } });
    var dlg;
    function los() {
      leeren(meld);
      Promise.resolve(ok(control.value)).then(function () { dlg.close(); }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); });
    }
    dlg = dialog(titel, H('div', null, H('p', { class: 'ink2', style: { marginTop: 0 }, text: text }), control, meld), [
      H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }),
      H('button', { class: 'btn primary', type: 'button', text: okText, onclick: los })
    ]);
    return dlg;
  }
  function herunterladen(name, text, typ) {
    var blob = new Blob([text], { type: typ || 'text/plain;charset=utf-8' });
    var url = URL.createObjectURL(blob);
    var a = H('a', { href: url, download: name });
    document.body.appendChild(a);
    a.click();
    setTimeout(function () { document.body.removeChild(a); URL.revokeObjectURL(url); }, 500);
  }
  function dateiInFeld(eingabeFeld, ziel) {
    eingabeFeld.addEventListener('change', function () {
      var fl = eingabeFeld.files && eingabeFeld.files[0];
      if (!fl) return;
      var rd = new FileReader();
      rd.onload = function () { ziel.value = String(rd.result || ''); };
      rd.readAsText(fl);
    });
  }

  // Erreichbarkeit eines Geräts aus der Geräteverwaltung (Felder pingOk, pingMs, snmpOk, pingZeit, unerreichbarSeit) im Format des Servers
  function quellenErreichbarkeit(q) {
    var ok = q.pingOk === true || q.snmpOk === true ? true : (q.pingOk === null && q.snmpOk === null ? null : false);
    var t = [];
    if (q.pingOk === true) t.push(q.pingMs !== null && q.pingMs !== undefined ? 'Ping ' + q.pingMs + ' ms' : 'Ping ok');
    else if (q.pingOk === false) t.push('Ping ohne Antwort');
    if (q.snmpOk === true) t.push('SNMP antwortet');
    else if (q.snmpOk === false) t.push('SNMP ohne Antwort');
    if (q.pingOk === false && q.snmpOk === false) t = ['Ping und SNMP ohne Antwort'];
    return { erreichbar: ok, text: t.join(', '), geprueft: q.pingZeit, unerreichbarSeit: q.unerreichbarSeit };
  }

  var ABFRAGE_STATUS = { 'OK': ['ok', 'In Ordnung'], 'Schon vorhanden': ['ok', 'In Ordnung'], 'Nicht erreichbar': ['offline', 'Nicht erreichbar'], 'Fehler': ['fehler', 'Fehler'] };
  function abfrageBadge(q) {
    if (!q.aktiv) return badge('inaktiv', 'Pausiert');
    if (!q.status) return badge('inaktiv', 'Noch nicht abgefragt');
    var s = ABFRAGE_STATUS[q.status] || ['warnung', q.status];
    return badge(s[0], s[1]);
  }

  // Ergebnis einer Testabfrage (Geräte und Profile)
  function testErgebnis(r) {
    var box = H('div');
    if (!r.ok) {
      box.appendChild(meldungBox('fehler', (r.status || 'Fehler') + ': ' + (r.meldung || 'Unbekannter Fehler') + (r.dauerMs ? ' (nach ' + sek(r.dauerMs) + ' s)' : '')));
      return box;
    }
    box.appendChild(meldungBox('ok', 'Die Abfrage war erfolgreich (' + sek(r.dauerMs) + ' s). Verwendetes Profil: ' + r.profil + '. Es wurde nichts gespeichert.'));
    var zeilen = [['Erreichbarkeit', r.erreichbarkeit ? (r.erreichbarkeit.text || '') : ''], ['Hersteller', r.hersteller], ['Modell', r.modell || r.produkt], ['Name', r.name], ['Standort', r.standort], ['Seriennummer', r.seriennummer || '(keine)'], ['Abfrage über', r.baseUrl]];
    r.zaehler = r.zaehler || []; r.material = r.material || [];
    var haupt = r.zaehler.filter(function (z) { return z.gruppe === 'haupt'; }).length;
    zeilen.push(['Zähler', haupt + ' Hauptzähler, ' + (r.zaehler.length - haupt) + ' Sende-Zähler']);
    zeilen.push(['Verbrauchsmaterial (SNMP)', String(r.material.length)]);
    zeilen.push(['Status, Papier, Fehler', r.anzahlStatus + ' Statusmeldungen, ' + r.anzahlPapier + ' Papierfächer, ' + r.anzahlFehler + ' Fehler']);
    box.appendChild(H('div', { style: { marginTop: '10px' } }, einfacheTabelle(['Eigenschaft', 'Wert'], zeilen.filter(function (z) { return z[1] !== undefined && z[1] !== null && z[1] !== ''; }))));
    if (r.zaehler.length) {
      var max = 60;
      box.appendChild(H('h3', { text: 'Zähler', style: { margin: '14px 0 6px', fontSize: '14px' } }));
      box.appendChild(einfacheTabelle(['Gruppe', 'Kennung', 'Name', 'Stand'], r.zaehler.slice(0, max).map(function (z) { return [z.gruppe, z.id, z.name || '-', fmt(z.anzahl)]; }), 3));
      if (r.zaehler.length > max) box.appendChild(H('div', { class: 'muted', text: 'Es werden die ersten ' + max + ' von ' + r.zaehler.length + ' Zählern gezeigt.' }));
    }
    if (r.material.length) {
      box.appendChild(H('h3', { text: 'Verbrauchsmaterial', style: { margin: '14px 0 6px', fontSize: '14px' } }));
      box.appendChild(einfacheTabelle(['Art', 'Farbe', 'Füllstand'], r.material.map(function (m) { return [m.art, m.farbe || '-', m.prozent === null || m.prozent === undefined ? 'unbekannt' : m.prozent + ' %']; }), 2));
    }
    return box;
  }

  // Wartet, bis ein angeforderter Durchlauf fertig ist, und zeigt den Fortschritt in "box"
  function ueberwacheLauf(box, fertig) {
    var gesehen = false, leer = 0, abbruch = false;
    function tick() {
      if (abbruch || !document.body.contains(box)) return;
      api('/api/abfrage/status').then(function (d) {
        var s = d.status;
        if (s.laeuft) { gesehen = true; leer = 0; box.textContent = 'Der Durchlauf läuft: ' + s.fertig + ' von ' + s.gesamt + ' Geräten fertig ...'; setTimeout(tick, 1500); }
        else if (gesehen) { box.textContent = ''; box.appendChild(meldungBox('ok', 'Der Durchlauf ist fertig.')); if (fertig) fertig(); }
        else if (++leer > 8) { box.textContent = ''; box.appendChild(meldungBox('fehler', 'Der Durchlauf wurde nicht gestartet. ' + (s.grund || ''))); }
        else setTimeout(tick, 1500);
      }).catch(function (e) { box.textContent = ''; box.appendChild(meldungBox('fehler', e.message)); });
    }
    box.textContent = 'Der Durchlauf wurde angefordert ...';
    setTimeout(tick, 1200);
    return function () { abbruch = true; };
  }

  // ---------- Einstellungen > Abfrage ----------
  function tabAbfrage(host) {
    return Promise.all([api('/api/einstellungen'), api('/api/abfrage/status')]).then(function (r) {
      var d = r[0], w = d.werte, el = {};
      var statusHost = H('div');
      var jetztMsg = H('div', { style: { marginTop: '10px' } });
      var gestoppt = false;

      function zeichneStatus(s) {
        leeren(statusHost);
        var st = s.status;
        var art = st.laeuft ? badge('ok', 'Durchlauf läuft') : st.aktiv ? badge('ok', 'Aktiv') : st.aus ? badge('inaktiv', 'Abgeschaltet') : badge('warnung', 'Nicht aktiv');
        var letzter = st.letzter ? zeitDe(st.letzter.gestartet) + ' (' + st.letzter.dauerS + ' s)' : 'noch keiner';
        var letzterZusatz = st.letzter ? st.letzter.ok + ' gespeichert, ' + st.letzter.vorhanden + ' schon vorhanden, ' + st.letzter.offline + ' nicht erreichbar, ' + st.letzter.fehler + ' Fehler' : null;
        statusHost.appendChild(H('div', { class: 'grid c4' },
          tile('Abfrage', art, st.laeuft ? st.fertig + ' von ' + st.gesamt + ' fertig' : null),
          tile('Geräte', s.aktiv + ' / ' + s.geraete, 'aktiv / eingetragen'),
          tile('Letzter Durchlauf', H('span', { style: { fontSize: '18px' }, text: letzter }), letzterZusatz),
          tile('Nächster Durchlauf', H('span', { style: { fontSize: '18px' }, text: st.naechster && !st.laeuft && st.aktiv ? zeitDe(st.naechster) : '-' }), 'Intervall: ' + s.intervall + (s.intervall === 1 ? ' Minute' : ' Minuten'))));
        if (st.grund && !(st.aktiv && !st.laeuft)) statusHost.appendChild(H('div', { class: 'banner' + (st.aktiv || st.laeuft ? '' : ' warn') }, st.grund));
        if (s.hinweis) statusHost.appendChild(H('div', { class: 'banner crit' }, s.hinweis));
        if (s.laeufe.length) {
          var zeilen = s.laeufe.map(function (l) { return [zeitDe(l.gestartet), l.ausloeser === 'manuell' ? 'manuell' : 'Zeitplan', String(l.geraete), String(l.ok), String(l.vorhanden), String(l.offline), String(l.fehler), l.dauerS + ' s']; });
          statusHost.appendChild(card('Letzte Durchläufe', 'Die letzten 20 Durchläufe (werden 90 Tage aufbewahrt).', einfacheTabelle(['Start', 'Auslöser', 'Geräte', 'Gespeichert', 'Schon vorhanden', 'Nicht erreichbar', 'Fehler', 'Dauer'], zeilen, 2)));
        }
      }
      function aktualisiere() {
        if (gestoppt) return;
        if (!state.route || state.route.path !== '/einstellungen/abfrage' || document.querySelector('dialog[open]')) return;
        api('/api/abfrage/status').then(zeichneStatus).catch(function () { });
      }
      var timer = setInterval(function () {
        if (!state.route || state.route.path !== '/einstellungen/abfrage' || !document.body.contains(statusHost)) { gestoppt = true; clearInterval(timer); return; }
        aktualisiere();
      }, 5000);

      zeichneStatus(r[1]);
      var jetzt = H('button', { class: 'btn', type: 'button', text: 'Alle aktiven Geräte jetzt abfragen', onclick: function () {
        jetzt.disabled = true; leeren(jetztMsg);
        api('/api/abfrage/jetzt', { method: 'POST', body: {} }).then(function () {
          ueberwacheLauf(jetztMsg, function () { jetzt.disabled = false; aktualisiere(); });
        }).catch(function (e) { jetztMsg.appendChild(meldungBox('fehler', e.message)); jetzt.disabled = false; });
      } });
      host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '12px' } }, jetzt, H('a', { class: 'btn', href: '#/einstellungen/geraete', text: 'Geräte verwalten' }), H('a', { class: 'btn', href: '#/einstellungen/profile', text: 'SNMP-Profile' })));
      host.appendChild(jetztMsg);
      host.appendChild(statusHost);

      // Einstellungen
      var form = H('form', { class: 'formular' });
      var an = checkbox(w['abfrage.aktiv'] === '1', 'Geräte automatisch nach Zeitplan abfragen');
      el['abfrage.aktiv'] = an.box;
      form.appendChild(feld('Abfrage', an.label, 'Ohne Haken wird nicht automatisch abgefragt. Mit „Jetzt abfragen“ geht es trotzdem.'));
      el['abfrage.intervall_minuten'] = eingabe('number', w['abfrage.intervall_minuten'], { min: 1, max: 1440, style: { width: '110px' } });
      form.appendChild(feld('Intervall (Minuten)', el['abfrage.intervall_minuten'], 'Die Durchläufe starten zu vollen Vielfachen des Intervalls (z. B. alle 5 Minuten: 8:00, 8:05, 8:10 ...).'));
      el['abfrage.parallel'] = eingabe('number', w['abfrage.parallel'], { min: 1, max: 32, style: { width: '110px' } });
      form.appendChild(feld('Parallele Abfragen', el['abfrage.parallel'], 'So viele Geräte werden gleichzeitig abgefragt. Das Speichern in der Datenbank erfolgt nacheinander.'));
      el['abfrage.zeitlimit_sekunden'] = eingabe('number', w['abfrage.zeitlimit_sekunden'], { min: 30, max: 3600, style: { width: '110px' } });
      form.appendChild(feld('Zeitlimit je Gerät (Sekunden)', el['abfrage.zeitlimit_sekunden'], 'Eine Abfrage, die länger dauert, wird abgebrochen und als Fehler gemeldet.'));

      var erreich = checkbox(w['abfrage.erreichbarkeit'] !== '0', 'Vor jeder Abfrage per Ping prüfen, ob das Gerät antwortet');
      el['abfrage.erreichbarkeit'] = erreich.box;
      form.appendChild(feld('Erreichbarkeit', erreich.label, 'Antwortet das Gerät nicht auf die Abfrage, prüft der Server zusätzlich per SNMP (sysUpTime). Ein Gerät gilt als „Nicht erreichbar“, wenn weder Ping noch SNMP antworten, sonst als „Keine Daten“. Der Ping läuft über das Programm ping des Servers; fehlt es oder fehlt das Recht dafür, zählt nur SNMP.'));
      el['abfrage.erreichbarkeit_ms'] = eingabe('number', w['abfrage.erreichbarkeit_ms'], { min: 200, max: 10000, step: 100, style: { width: '110px' } });
      form.appendChild(feld('Wartezeit der Prüfung (Millisekunden)', el['abfrage.erreichbarkeit_ms'], 'So lange wartet der Server auf die Antwort auf Ping und SNMP. Standard: 1500.'));

      form.appendChild(H('h3', { text: 'SNMP (Standardwerte)', style: { margin: '10px 0 0', fontSize: '15px' } }));
      el['abfrage.snmp_community'] = eingabe('text', w['abfrage.snmp_community'], { maxlength: 100, style: { width: '100%', maxWidth: '260px' } });
      form.appendChild(feld('Community', el['abfrage.snmp_community'], 'Gilt für alle Geräte, bei denen keine eigene Community eingetragen ist und das Profil keine vorgibt (nur lesen).'));
      el['abfrage.snmp_version'] = auswahl([['1', 'SNMP v1'], ['2c', 'SNMP v2c']], w['abfrage.snmp_version']);
      form.appendChild(feld('Version', el['abfrage.snmp_version'], 'Gilt, wenn weder das Gerät noch das Profil eine Version vorgeben. SNMP v3 wird nicht unterstützt.'));

      form.appendChild(H('h3', { text: 'SNMP-Profile aus Observium', style: { margin: '10px 0 0', fontSize: '15px' } }));
      el['observium.proxy'] = eingabe('text', w['observium.proxy'], { maxlength: 200, placeholder: 'leer = Einstellung des Servers', style: { width: '100%', maxWidth: '420px' } });
      form.appendChild(feld('Proxy für den Abruf', el['observium.proxy'], 'Der Server ruft die MIB-Seiten von mibs.observium.org ab (Einstellungen > SNMP-Profile > „Aus Observium …“). Leer = Proxy-Einstellung des Servers, „direkt“ = ohne Proxy, sonst eine Adresse wie http://proxy.example.org:3128 (Anmeldung mit dem Konto des Servers). Ohne Internetzugang des Servers lässt sich der Text der MIB-Seite auch einfügen.'));

      form.appendChild(H('h3', { text: 'Protokoll', style: { margin: '10px 0 0', fontSize: '15px' } }));
      el['allgemein.log_tage'] = eingabe('number', w['allgemein.log_tage'], { min: 0, max: 3650, style: { width: '110px' } });
      form.appendChild(feld('Aufbewahren (Tage)', el['allgemein.log_tage'], 'Protokolldateien im Ordner logs. 0 = nie löschen.'));

      var msg = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, msg));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(el).forEach(function (k) { werte[k] = el[k].type === 'checkbox' ? (el[k].checked ? '1' : '0') : el[k].value; });
        var body = { werte: werte };
        speichern.disabled = true;
        speichereEinstellungen(body).then(function () { leeren(msg).appendChild(meldungBox('ok', 'Gespeichert. Die neuen Werte gelten ab dem nächsten Durchlauf.')); setTimeout(function () { if (state.route && state.route.path === '/einstellungen/abfrage') render(); }, 900); })
          .catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(H('div', { style: { marginTop: '16px' } }, card('Einstellungen der Abfrage', 'Gilt für alle Geräte. Pro Gerät und pro Profil lassen sich Abweichungen eintragen.', form)));
    });
  }

  // ---------- Einstellungen > Geräte ----------
  function tabGeraete(host) {
    // Die Seite erscheint, sobald die Geräteliste und die Einstellungen da sind (beides nur Datenbankabfragen). Die Drucker
    // des Windows-Druckservers lädt die Seite danach nach: Das Einlesen der Drucker kann länger dauern, die Liste der
    // Geräte soll nicht darauf warten. Schlägt das Nachladen fehl, funktioniert die Geräteliste trotzdem.
    return Promise.all([api('/api/abfrage/geraete'), api('/api/einstellungen?kurz=1')]).then(function (r) {
      var d = r[0], std = r[1].werte;
      var dz = { laden: true, fehler: '', rechner: '', drucker: [], geraete: [], zugeordnet: 0, freigegeben: 0, abgleich: {}, statistik: false };
      var standortName = {};
      d.standorte.forEach(function (sc) { standortName[sc.nummer] = sc.name; });
      var auswahlMenge = {};
      var statusMsg = H('div', { style: { margin: '8px 0' } });
      var infoAuswahl = H('span', { class: 'muted' });

      function zaehleAuswahl() { return Object.keys(auswahlMenge).filter(function (k) { return auswahlMenge[k]; }); }
      function aktualisiereAuswahl() { var n = zaehleAuswahl().length; infoAuswahl.textContent = n ? n + ' ausgewählt' : ''; aktion.disabled = !n; }
      function neuLaden() { render(); }
      function jetztAbfragen(ids) {
        leeren(statusMsg);
        api('/api/abfrage/jetzt', { method: 'POST', body: ids ? { ids: ids } : {} }).then(function () { ueberwacheLauf(statusMsg, neuLaden); })
          .catch(function (e) { statusMsg.appendChild(meldungBox('fehler', e.message)); });
      }

      var kopf = H('div', { class: 'aktionen', style: { marginBottom: '8px' } },
        H('button', { class: 'btn primary', type: 'button', text: 'Gerät hinzufügen', onclick: function () { geraetDialog(null, d.profile, std, d.standorte, neuLaden, dz); } }),
        H('button', { class: 'btn', type: 'button', text: 'Mehrere hinzufügen …', onclick: function () { listenDialog(neuLaden); } }),
        H('button', { class: 'btn', type: 'button', text: 'Alle jetzt abfragen', onclick: function () { jetztAbfragen(null); } }),
        H('button', { class: 'btn', type: 'button', text: 'Liste exportieren', onclick: function () {
          var z = ['# Geraeteliste: <Adresse> [Profil] [Community], "-" = nicht angegeben'];
          d.geraete.forEach(function (g) { z.push([g.ziel, g.profil || '-', g.community || '-'].join('\t')); });
          herunterladen('geraete.txt', z.join('\r\n') + '\r\n');
        } }));
      host.appendChild(kopf);

      function anwenden(a, wert) {
        var ids = zaehleAuswahl().map(Number);
        return api('/api/abfrage/geraete/aktion', { method: 'POST', body: { ids: ids, aktion: a, wert: wert } }).then(neuLaden);
      }
      var aktionWahl = auswahl([['aktivieren', 'Aktivieren'], ['deaktivieren', 'Pausieren'], ['profil', 'Profil setzen …'], ['standort', 'Standort setzen …'], ['community', 'Community setzen …'], ['loeschen', 'Löschen']], 'aktivieren');
      aktionWahl.setAttribute('aria-label', 'Aktion für die ausgewählten Geräte');
      var aktion = H('button', { class: 'btn', type: 'button', text: 'Auf Auswahl anwenden', disabled: true, onclick: function () {
        var n = zaehleAuswahl().length, a = aktionWahl.value;
        function fehler(e) { leeren(statusMsg).appendChild(meldungBox('fehler', e.message)); }
        if (a === 'profil') {
          var po = [['', 'Automatisch erkennen']]; d.profile.forEach(function (p) { po.push([p, p]); });
          kleinDialog('Profil setzen', 'Profil für die ' + n + ' ausgewählten Geräte:', auswahl(po, ''), 'Setzen', function (v) { return anwenden('profil', v); });
        }
        else if (a === 'standort') {
          if (!d.standorte.length) { leeren(statusMsg).appendChild(meldungBox('fehler', 'Es ist noch kein Standort angelegt. Standorte legen Sie unter Einstellungen > Standorte an.')); return; }
          var so = [['', '(kein Standort)']]; d.standorte.forEach(function (sc) { so.push([sc.nummer, sc.name + ' (' + sc.nummer + ')']); });
          kleinDialog('Standort setzen', 'Standort für die ' + n + ' ausgewählten Geräte:', auswahl(so, ''), 'Setzen', function (v) { return anwenden('standort', v); });
        }
        else if (a === 'community') {
          kleinDialog('Community setzen', 'SNMP-Community für die ' + n + ' ausgewählten Geräte. Leer lassen, um wieder die Community des Profils bzw. die Standard-Community zu verwenden.', eingabe('text', '', { maxlength: 100, style: { width: '100%' } }), 'Setzen', function (v) { return anwenden('community', v); });
        }
        else if (a === 'loeschen') {
          if (window.confirm(n + ' Gerät(e) aus der Abfrage entfernen? Die bereits gespeicherten Messwerte bleiben erhalten.')) anwenden('loeschen', '').catch(fehler);
        }
        else anwenden(a, '').catch(fehler);
      } });
      function setzeSichtbare(an) {
        if (!an) auswahlMenge = {};
        Array.prototype.forEach.call(host.querySelectorAll('input[data-sel]'), function (cb) { cb.checked = an; if (an) auswahlMenge[cb.getAttribute('data-sel')] = true; });
        aktualisiereAuswahl();
      }
      host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '8px' } },
        H('button', { class: 'btn klein', type: 'button', text: 'Alle angezeigten auswählen', onclick: function () { setzeSichtbare(true); } }),
        H('button', { class: 'btn klein', type: 'button', text: 'Auswahl aufheben', onclick: function () { setzeSichtbare(false); } }),
        aktionWahl, aktion, infoAuswahl));
      host.appendChild(statusMsg);

      var cols = [
        { k: 'sel', t: '', suche: false, nosort: true, r: function (g) {
          var cb = H('input', { type: 'checkbox', 'data-sel': String(g.id), 'aria-label': g.ziel + ' auswählen' });
          cb.checked = !!auswahlMenge[g.id];
          cb.addEventListener('change', function () { auswahlMenge[g.id] = cb.checked; aktualisiereAuswahl(); });
          return cb;
        } },
        { k: 'ziel', t: 'Gerät', v: function (g) { return (g.bezeichnung || freigabeName(g) || g.nameErfasst || '') + ' ' + g.ziel + ' ' + (g.modell || g.modellErfasst || ''); }, r: function (g) {
          var name = g.bezeichnung || freigabeName(g) || g.nameErfasst, modell = g.modell || g.modellErfasst;
          return H('div', null, H('b', null, name || adresseLink(g.ziel, '')),
            name ? H('div', { class: 'muted', style: { fontSize: '12px' } }, adresseLink(g.ziel, '')) : null,
            modell ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: modell }) : null);
        } },
        { k: 'ort', t: 'Standort / Raum', v: function (g) { return (standortName[g.standortNr] || g.standortNr || '') + ' ' + (g.raum || ''); }, r: function (g) {
          if (!g.standortNr && !g.raum) return H('span', { class: 'muted', text: '-' });
          return H('div', null, g.standortNr ? (standortName[g.standortNr] || H('span', { class: 'muted', text: 'Standort ' + g.standortNr + ' (nicht in der Liste)' })) : null,
            g.raum ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'Raum ' + g.raum }) : null);
        } },
        { k: 'status', t: 'Status', v: function (g) { return g.aktiv ? (g.status || 'zz') : 'zzz'; }, r: function (g) {
          return H('div', null, abfrageBadge(g), g.meldung ? H('div', { class: 'muted', style: { fontSize: '12px', maxWidth: '340px', wordBreak: 'break-word' }, text: g.meldung }) : null);
        } },
        { k: 'erreichbar', t: 'Erreichbarkeit', suche: false, v: function (g) { return g.aktiv && g.pingZeit ? (g.pingOk === true || g.snmpOk === true ? 1 : 0) : null; }, r: function (g) {
          if (!g.aktiv || !g.pingZeit) return H('span', { class: 'muted', text: '-', title: 'Noch nicht geprüft' });
          return erreichbarkeitZelle(quellenErreichbarkeit(g));
        } },
        { k: 'zeit', t: 'Letzte Abfrage', suche: false, v: function (g) { return g.letzteAbfrage; }, r: function (g) {
          return H('div', null, g.letzteAbfrage ? zeitDe(g.letzteAbfrage) : '-', g.dauerMs !== null && g.dauerMs !== undefined ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: sek(g.dauerMs) + ' s' }) : null);
        } },
        { k: 'profil', t: 'Profil', v: function (g) { return g.profil || g.letztesProfil || ''; }, r: function (g) {
          return g.profil ? g.profil : H('span', null, 'Automatisch', g.letztesProfil ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: g.letztesProfil }) : null);
        } },
        { k: 'sn', t: 'Seriennummer', v: function (g) { return g.seriennummer; }, r: function (g) {
          if (!g.seriennummer) return H('span', { class: 'muted', text: '-' });
          return g.geraetId ? H('a', { href: geraetLink(g.geraetId), text: g.seriennummer }) : g.seriennummer;
        } },
        { k: 'ds', t: 'Drucker auf dem Druckserver', v: function (g) { return arr(g.druckserver).map(function (x) { return x.name + ' ' + (x.freigabe || ''); }).join(' '); }, r: function (g) {
          var l = arr(g.druckserver);
          if (!l.length) return H('span', { class: 'muted', text: '-' });
          return H('div', null, l.map(function (x) {
            return H('div', { title: (x.zuordnung === 'auto' ? 'Automatisch über die Adresse zugeordnet' : 'Von Hand zugeordnet') + (x.vorhanden ? '' : ', auf dem Druckserver nicht mehr vorhanden') },
              x.name, x.vorhanden ? null : H('span', { class: 'muted', text: ' (entfernt)' }));
          }));
        } },
        { k: 'akt', t: '', suche: false, nosort: true, r: function (g) {
          return H('div', { class: 'aktionen' },
            H('button', { class: 'btn klein', type: 'button', text: 'Bearbeiten', onclick: function () { geraetDialog(g, d.profile, std, d.standorte, neuLaden, dz); } }),
            H('button', { class: 'btn klein', type: 'button', text: 'Jetzt abfragen', onclick: function () { jetztAbfragen([g.id]); } }));
        } }
      ];
      // Drucker des Windows-Druckservers: Stand der Zuordnung und Dialog (wird nach dem Laden der Drucker gefüllt)
      var dzKnopf = H('button', { class: 'btn', type: 'button', text: 'Drucker des Druckservers zuordnen …', onclick: function () { druckerZuordnungDialog(dz, neuLaden); } });
      var dzHost = H('div');
      function zeichneDz() {
        leeren(dzHost);
        if (dz.laden) {
          dzHost.appendChild(H('div', { class: 'banner' }, H('b', { text: 'Windows-Druckserver: ' }), 'Die Drucker werden gelesen …'));
          return;
        }
        if (dz.fehler) {
          dzHost.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Die Drucker des Druckservers konnten nicht geladen werden. ' }), dz.fehler));
          return;
        }
        var ab = dz.abgleich || {};
        var offen = dz.drucker.filter(function (x) { return x.freigegeben && !x.quelleId; }).length;
        var dzText;
        if (ab.ok === false) dzText = 'Die Drucker dieses Rechners (' + dz.rechner + ') konnten nicht gelesen werden: ' + (ab.meldung || 'unbekannter Fehler');
        else if (!dz.freigegeben) dzText = 'Auf diesem Rechner (' + dz.rechner + ') ist kein Drucker freigegeben. Die Zuordnung gibt es nur, wenn der Server auf dem Windows-Druckserver läuft.';
        else dzText = dz.zugeordnet + ' von ' + dz.freigegeben + ' freigegebenen Druckern auf ' + dz.rechner + ' sind einem Gerät zugeordnet' + (offen ? ', ' + offen + ' noch nicht.' : '.');
        dzHost.appendChild(H('div', { class: 'banner' + (ab.ok === false || offen ? ' warn' : '') }, H('b', { text: 'Windows-Druckserver: ' }), dzText,
          H('div', { class: 'muted', style: { fontSize: '12px', marginTop: '4px' }, text: 'Die Zuordnung erfolgt automatisch über die Adresse des Druckeranschlusses und lässt sich von Hand ändern. Über sie zeigt die Seite eines Geräts die letzten Druckaufträge mit Benutzer.' }),
          H('div', { class: 'aktionen', style: { marginTop: '8px' } }, dzKnopf)));
      }
      zeichneDz();
      host.appendChild(dzHost);
      host.appendChild(card('Geräte der Abfrage', d.geraete.length + (d.geraete.length === 1 ? ' Gerät' : ' Geräte') + ' eingetragen. Pausierte Geräte werden nicht automatisch abgefragt.',
        tabelle(cols, d.geraete, { suche: 'Gerät oder Modell suchen', sort: { k: 'ziel', dir: 'asc' }, max: 500, leer: 'Es sind noch keine Geräte eingetragen. Mit „Gerät hinzufügen“ oder „Mehrere hinzufügen“ beginnen.' })));
      if (!d.profile.length) host.appendChild(H('div', { class: 'banner warn', style: { marginTop: '12px' } }, H('b', { text: 'Es gibt noch kein SNMP-Profil. ' }), 'Ohne Profil kann kein Gerät abgefragt werden. ', H('a', { href: '#/einstellungen/profile', text: 'Profile anlegen oder importieren' })));

      // Drucker des Windows-Druckservers nachladen (ohne Auftragszahlen, die lädt erst der Zuordnungsdialog)
      api('/api/druckserver/drucker?kurz=1').then(function (r) {
        Object.keys(r).forEach(function (k) { dz[k] = r[k]; });
        dz.drucker = arr(dz.drucker); dz.geraete = arr(dz.geraete);
        dz.fehler = ''; dz.laden = false;
        if (!host.isConnected) return;
        zeichneDz();
        // Hat der Abgleich Zuordnungen geändert, stimmt die Spalte „Drucker auf dem Druckserver“ nicht mehr: neu aufbauen,
        // sofern der Benutzer noch nichts ausgewählt hat und noch auf dieser Seite ist
        if (r.geaendert && !zaehleAuswahl().length && state.route && state.route.path === '/einstellungen/geraete') neuLaden();
      }).catch(function (e) {
        if (e.anmeldung) return;
        dz.laden = false; dz.fehler = e.message;
        if (host.isConnected) zeichneDz();
      });
    });
  }

  function geraetDialog(q, profile, std, standorte, fertig, dz) {
    var neu = !q;
    q = q || { id: 0, ziel: '', bezeichnung: '', modell: '', modellErfasst: '', nameErfasst: '', aktiv: true, profil: '', community: '', snmpVersion: '', notiz: '', standortNr: '', raum: '' };
    var f = {};
    var form = H('form', { class: 'formular', style: { maxWidth: 'none' } });
    f.ziel = eingabe('text', q.ziel, { required: true, maxlength: 255, placeholder: '192.0.2.2 oder drucker01.example.com', style: { width: '100%' } });
    form.appendChild(feld('Adresse', f.ziel, 'IP-Adresse oder Hostname des Geräts, ohne http:// und ohne Port.'));
    var nameFrei = freigabeName(q);
    f.bezeichnung = eingabe('text', q.bezeichnung, { maxlength: 150, placeholder: nameFrei || q.nameErfasst || 'z. B. Kopierer Sekretariat', style: { width: '100%' } });
    form.appendChild(feld('Gerätename', f.bezeichnung, 'Dieser Name erscheint in allen Listen, Dashboards, Berichten und Exporten, immer zusammen mit Standort und Raum. Leer: der Freigabename des zugeordneten Druckers auf dem Druckserver' + (nameFrei ? ' (aktuell: ' + nameFrei + ')' : '') + ', ohne zugeordneten Drucker der Name, den das Gerät selbst meldet' + (q.nameErfasst ? ' (aktuell: ' + q.nameErfasst + ')' : '') + '.'));
    f.modell = eingabe('text', q.modell, { maxlength: 150, placeholder: q.modellErfasst || 'z. B. iR-ADV C3926', style: { width: '100%', maxWidth: '360px' } });
    form.appendChild(feld('Modell', f.modell, 'Das Modell wird bei jeder Abfrage vom Gerät gelesen' + (q.modellErfasst ? ' (aktuell: ' + q.modellErfasst + ')' : '') + '. Ein hier eingetragenes Modell dient nur der Anzeige in der Geräteliste; die Auswertungen verwenden das vom Gerät gelesene Modell.'));
    var so = [['', '(kein Standort)']]; standorte.forEach(function (sc) { so.push([sc.nummer, sc.name + ' (' + sc.nummer + ')']); });
    f.standort = auswahl(so, q.standortNr || '');
    form.appendChild(feld('Standort', f.standort, standorte.length ? 'Die Standorte werden unter Einstellungen > Standorte gepflegt. Die Zuordnung erfolgt über die Standortnummer, eine Umbenennung des Standorts wirkt sich also automatisch aus.' : 'Es ist noch kein Standort angelegt. Standorte legen Sie unter Einstellungen > Standorte an.'));
    f.raum = eingabe('text', q.raum, { maxlength: 100, placeholder: 'z. B. A 204 oder Besprechungsraum', style: { width: '100%', maxWidth: '300px' } });
    form.appendChild(feld('Raum', f.raum, 'Freitext, zum Beispiel die Raumnummer.'));
    var akt = checkbox(q.aktiv, 'Gerät abfragen'); f.aktiv = akt.box;
    form.appendChild(feld('Aktiv', akt.label, 'Ohne Haken wird das Gerät nicht mehr abgefragt (die Daten bleiben erhalten).'));
    var po = [['', 'Automatisch erkennen']]; profile.forEach(function (p) { po.push([p, p]); });
    f.profil = auswahl(po, q.profil);
    form.appendChild(feld('SNMP-Profil', f.profil, 'Bei „Automatisch“ wird das Profil anhand von sysObjectID und sysDescr des Geräts bestimmt.'));
    f.community = eingabe('text', q.community, { maxlength: 100, placeholder: 'Standard: ' + std['abfrage.snmp_community'], style: { width: '100%', maxWidth: '300px' } });
    form.appendChild(feld('SNMP-Community', f.community, 'Leer = Community des Profils, sonst die Standard-Community.'));
    f.snmpVersion = auswahl([['', 'Standard (Profil oder ' + std['abfrage.snmp_version'] + ')'], ['1', 'SNMP v1'], ['2c', 'SNMP v2c']], q.snmpVersion);
    form.appendChild(feld('SNMP-Version', f.snmpVersion));
    f.notiz = textbereich(q.notiz, 2);
    form.appendChild(feld('Notiz', f.notiz));
    // Drucker des Windows-Druckservers, über die auf dieses Gerät gedruckt wird (nur bei gespeicherten Geräten)
    var dsBoxen = [], dsVorher = '';
    function dsAuswahl() { return dsBoxen.filter(function (x) { return x.box.checked; }).map(function (x) { return x.id; }).sort(function (a, b) { return a - b; }); }
    if (!neu && dz && !dz.fehler && arr(dz.drucker).length) {
      var dsListe = H('div', { style: { maxHeight: '190px', overflow: 'auto', border: '1px solid var(--grid)', borderRadius: '6px', padding: '6px 10px' } });
      arr(dz.drucker).slice().sort(function (a, b) {
        var ea = a.quelleId === q.id ? 0 : 1, eb = b.quelleId === q.id ? 0 : 1;
        return ea !== eb ? ea - eb : String(a.name).localeCompare(String(b.name), 'de', { numeric: true, sensitivity: 'base' });
      }).forEach(function (x) {
        var zusatz = [];
        if (x.adresse || x.port) zusatz.push(x.adresse || x.port);
        if (!x.vorhanden) zusatz.push('nicht mehr vorhanden');
        if (x.quelleId && x.quelleId !== q.id) zusatz.push('derzeit: ' + (x.geraet || 'anderes Gerät'));
        var cb = checkbox(x.quelleId === q.id, H('span', null, druckerName(x), zusatz.length ? H('span', { class: 'muted', text: ' - ' + zusatz.join(', ') }) : null));
        dsBoxen.push({ id: x.id, box: cb.box });
        dsListe.appendChild(cb.label);
      });
      dsVorher = dsAuswahl().join(',');
      form.appendChild(feld('Drucker auf dem Druckserver', dsListe, 'Freigegebene Drucker des Windows-Druckservers (' + dz.rechner + '), über die auf dieses Gerät gedruckt wird. Drucker mit passender Anschlussadresse sind automatisch angehakt. Die Auswahl bestimmt, welche Druckaufträge auf der Seite des Geräts erscheinen.'));
    }
    if (!neu && dz && dz.laden) {
      form.appendChild(feld('Drucker auf dem Druckserver', H('span', { class: 'muted', text: 'Die Drucker des Druckservers werden noch gelesen. Zum Ändern der Zuordnung den Dialog in einigen Sekunden erneut öffnen.' }), ''));
    }
    var meld = H('div'), testBox = H('div');
    form.appendChild(meld);
    form.appendChild(testBox);

    function daten() {
      var b = { ziel: f.ziel.value, bezeichnung: f.bezeichnung.value, modell: f.modell.value, aktiv: f.aktiv.checked, profil: f.profil.value, community: f.community.value, snmpVersion: f.snmpVersion.value,
        notiz: f.notiz.value, standortNr: f.standort.value, raum: f.raum.value };
      return b;
    }
    var dlg;
    var knopfTest = H('button', { class: 'btn', type: 'button', text: 'Verbindung testen', onclick: function () {
      leeren(meld); leeren(testBox);
      if (!f.ziel.value.trim()) { meld.appendChild(meldungBox('fehler', 'Bitte zuerst eine Adresse eingeben.')); return; }
      knopfTest.disabled = true;
      testBox.appendChild(H('div', { class: 'muted', text: 'Das Gerät wird abgefragt. Das kann bis zu einer Minute dauern ...' }));
      var b = daten(); b.quelleId = q.id;
      api('/api/abfrage/test', { method: 'POST', body: b }).then(function (res) { leeren(testBox).appendChild(testErgebnis(res)); })
        .catch(function (e) { leeren(testBox).appendChild(meldungBox('fehler', e.message)); }).then(function () { knopfTest.disabled = false; });
    } });
    var knopfSpeichern = H('button', { type: 'submit', hidden: true, 'aria-hidden': 'true', tabindex: '-1' });
    form.appendChild(knopfSpeichern);
    form.addEventListener('submit', function (e) {
      e.preventDefault(); leeren(meld); knopfSpeichern.disabled = true;
      api(neu ? '/api/abfrage/geraete' : '/api/abfrage/geraete/' + q.id, { method: neu ? 'POST' : 'PUT', body: daten() }).then(function () {
        // Geänderte Auswahl der Drucker des Druckservers speichern
        if (!dsBoxen.length || dsAuswahl().join(',') === dsVorher) return null;
        return api('/api/druckserver/geraetequelle/' + q.id + '/drucker', { method: 'PUT', body: { ids: dsAuswahl() } });
      }).then(function () { dlg.close(); fertig(); })
        .catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); knopfSpeichern.disabled = false; });
    });
    var knoepfe = [knopfTest];
    if (!neu) knoepfe.push(H('button', { class: 'btn gefahr', type: 'button', text: 'Löschen', onclick: function () {
      if (!window.confirm('Gerät ' + q.ziel + ' aus der Abfrage entfernen? Die bereits gespeicherten Messwerte bleiben erhalten.')) return;
      api('/api/abfrage/geraete/' + q.id, { method: 'DELETE', body: {} }).then(function () { dlg.close(); fertig(); }).catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); });
    } }));
    knoepfe.push(H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }));
    knoepfe.push(H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () { if (form.requestSubmit) form.requestSubmit(); else knopfSpeichern.click(); } }));
    dlg = dialog(neu ? 'Gerät hinzufügen' : 'Gerät bearbeiten', form, knoepfe);
  }

  // ---------- Drucker des Windows-Druckservers den Geräten zuordnen ----------
  // Freigabename des zugeordneten Druckers auf dem Druckserver: Standardname eines Geräts (wie auf dem Server: nur vorhandene Drucker, alphabetisch der erste)
  function freigabeName(g) {
    var l = arr(g && g.druckserver).filter(function (x) { return x.vorhanden && x.freigabe; }).map(function (x) { return String(x.freigabe).trim(); }).filter(Boolean).sort();
    return l.length ? l[0] : '';
  }
  function druckerName(x) { return x.freigabe && String(x.freigabe).toLowerCase() !== String(x.name).toLowerCase() ? x.name + ' (Freigabe ' + x.freigabe + ')' : x.name; }
  function druckerZuordnungDialog(dz, fertig) {
    var geaendert = false;
    var meld = H('div', { style: { margin: '8px 0' } });
    var kopfText = H('div', { class: 'ink2' });
    var host = H('div');
    var nurOffen = checkbox(false, 'Nur Drucker ohne Gerät anzeigen');
    function geraeteOptionen() {
      return arr(dz.geraete).slice().sort(function (a, b) { return String(a.anzeige).localeCompare(String(b.anzeige), 'de', { numeric: true, sensitivity: 'base' }); });
    }
    function hinweisText(x) {
      if (x.zuordnung !== 'auto') return x.quelleId ? 'Von Hand zugeordnet' : 'Von Hand: kein Gerät';
      return x.quelleId ? 'Automatisch: ' + (x.geraet || 'Gerät ' + x.quelleId) : 'Automatisch: kein Gerät mit dieser Adresse gefunden';
    }
    function kopf() {
      kopfText.textContent = dz.zugeordnet + ' von ' + dz.freigegeben + ' freigegebenen Druckern auf ' + dz.rechner + ' sind einem Gerät zugeordnet.'
        + (dz.abgleich && dz.abgleich.zeit ? ' Letzter Abgleich: ' + zeitDe(dz.abgleich.zeit) + '.' : '');
    }
    function zeichne() {
      leeren(host);
      kopf();
      var ab = dz.abgleich || {};
      if (ab.ok === false && ab.meldung) host.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Die Drucker dieses Rechners konnten nicht gelesen werden. ' }), ab.meldung));
      var go = geraeteOptionen();
      var liste = arr(dz.drucker).filter(function (x) { return !nurOffen.box.checked || !x.quelleId; });
      var cols = [
        { k: 'name', t: 'Drucker', v: function (x) { return x.name + ' ' + (x.freigabe || ''); }, r: function (x) {
          return H('div', null, H('b', { text: x.name }),
            x.freigabe ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'Freigabe: ' + x.freigabe }) : null,
            !x.vorhanden ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'Nicht mehr vorhanden oder nicht freigegeben (nur aus Druckaufträgen bekannt)' }) : null);
        } },
        { k: 'port', t: 'Anschluss', v: function (x) { return (x.adresse || '') + ' ' + (x.port || ''); }, r: function (x) {
          return H('div', null, x.adresse || x.port || '-', x.adresse && x.port && x.port !== x.adresse ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.port }) : null);
        } },
        { k: 'auftraege', t: 'Aufträge (30 Tage)', num: true, suche: false, v: function (x) { return x.auftraege30; }, r: function (x) {
          if (x.auftraege30 === null || x.auftraege30 === undefined) return H('span', { class: 'muted', text: dz.statistik ? '-' : '…' });
          return H('div', null, fmt(x.auftraege30), x.letzterAuftrag ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'zuletzt ' + zeitDe(x.letzterAuftrag) }) : null);
        } },
        { k: 'geraet', t: 'Gerät', v: function (x) { return x.geraet || ''; }, r: function (x) {
          var opt = [['auto', 'Automatisch über die Adresse'], ['0', '(kein Gerät)']];
          go.forEach(function (g) { opt.push([String(g.id), g.anzeige + (g.ziel && g.anzeige.indexOf(g.ziel) < 0 ? ' - ' + g.ziel : '')]); });
          var sel = auswahl(opt, x.zuordnung === 'auto' ? 'auto' : (x.quelleId ? String(x.quelleId) : '0'));
          sel.setAttribute('aria-label', 'Gerät für den Drucker ' + x.name);
          sel.style.maxWidth = '340px';
          var hin = H('div', { class: 'muted', style: { fontSize: '12px', marginTop: '3px' }, text: hinweisText(x) });
          sel.addEventListener('change', function () {
            var body = sel.value === 'auto' ? { modus: 'auto' } : { modus: 'manuell', quelleId: sel.value === '0' ? null : Number(sel.value) };
            sel.disabled = true; leeren(meld);
            api('/api/druckserver/drucker/' + x.id, { method: 'PUT', body: body }).then(function (r) {
              geaendert = true;
              r.drucker = arr(r.drucker); r.geraete = arr(r.geraete);
              var neu = r.drucker.filter(function (y) { return y.id === x.id; })[0];
              // Zeile an Ort und Stelle aktualisieren (die Suche und die Sortierung bleiben erhalten)
              if (neu) Object.keys(neu).forEach(function (k) { if (k !== 'auftraege30' && k !== 'seiten30' && k !== 'letzterAuftrag') x[k] = neu[k]; });
              dz.zugeordnet = r.zugeordnet; dz.freigegeben = r.freigegeben; dz.abgleich = r.abgleich;
              hin.textContent = hinweisText(x);
              kopf();
            }).catch(function (e) {
              sel.value = x.zuordnung === 'auto' ? 'auto' : (x.quelleId ? String(x.quelleId) : '0');
              meld.appendChild(meldungBox('fehler', e.message));
            }).then(function () { sel.disabled = false; });
          });
          return H('div', null, sel, hin);
        } }
      ];
      host.appendChild(tabelle(cols, liste, { suche: 'Drucker, Anschluss oder Gerät suchen', sort: { k: 'name', dir: 'asc' }, max: 500,
        leer: nurOffen.box.checked ? 'Alle Drucker sind einem Gerät zugeordnet.' : 'Es sind keine Drucker bekannt. Läuft der Server auf dem Windows-Druckserver und sind dort Drucker freigegeben?' }));
    }
    nurOffen.box.addEventListener('change', zeichne);
    // Die Auftragszahlen der letzten 30 Tage lädt der Server nur auf Anfrage (die Auswertung aller Aufträge dauert)
    if (dz.statistik === false) {
      api('/api/druckserver/drucker').then(function (r) {
        var nach = {};
        arr(r.drucker).forEach(function (y) { nach[y.id] = y; });
        arr(dz.drucker).forEach(function (x) { var y = nach[x.id]; if (y) { x.auftraege30 = y.auftraege30; x.seiten30 = y.seiten30; x.letzterAuftrag = y.letzterAuftrag; } });
        dz.statistik = true;
        zeichne();
      }).catch(function () { dz.statistik = true; zeichne(); });
    }
    var abgleich = H('button', { class: 'btn', type: 'button', text: 'Drucker neu einlesen', onclick: function () {
      abgleich.disabled = true; leeren(meld);
      api('/api/druckserver/drucker/abgleich', { method: 'POST', body: {} }).then(function (r) {
        geaendert = true;
        Object.keys(r).forEach(function (k) { dz[k] = r[k]; });
        dz.drucker = arr(dz.drucker); dz.geraete = arr(dz.geraete);
        zeichne();
        meld.appendChild(meldungBox(dz.abgleich && dz.abgleich.ok === false ? 'fehler' : 'ok', dz.abgleich && dz.abgleich.ok === false ? (dz.abgleich.meldung || 'Die Drucker konnten nicht gelesen werden.') : 'Die Drucker wurden neu eingelesen und zugeordnet.'));
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); }).then(function () { abgleich.disabled = false; });
    } });
    var body = H('div', null,
      H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Jeder freigegebene Drucker des Druckservers gehört zu einem Gerät der Geräteliste. Bei „Automatisch“ vergleicht der Server die Adresse des Druckeranschlusses mit der Adresse der Geräte; passt nichts oder das Falsche, wählen Sie das Gerät von Hand. Die Auswahl wird sofort gespeichert.' }),
      kopfText, H('div', { class: 'aktionen', style: { margin: '10px 0 4px' } }, abgleich, nurOffen.label), meld, host);
    zeichne();
    var dlg = dialog('Drucker des Druckservers zuordnen', body, [H('button', { class: 'btn primary', type: 'button', text: 'Fertig', onclick: function () { dlg.close(); } })]);
    dlg.classList.add('breit');
    dlg.addEventListener('close', function () { if (geaendert) fertig(); });
    return dlg;
  }

  function listenDialog(fertig) {
    var body = H('div');
    body.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Eine Zeile je Gerät: Adresse, danach optional Profil und SNMP-Community, getrennt durch Leerzeichen, Tabulator oder Semikolon. „-“ bedeutet „nicht angegeben“. Text hinter # wird ignoriert. Bereits vorhandene Adressen bleiben unverändert. Das Format entspricht der früheren geraete.txt.' }));
    var ta = textbereich('', 12, '192.0.2.2\n192.0.2.3   canon-ir-adv\n10.0.0.5      printer-mib   meine-community\n10.0.0.6      -             meine-community');
    var datei = H('input', { type: 'file', accept: '.txt,.csv,text/plain' });
    dateiInFeld(datei, ta);
    body.appendChild(ta);
    body.appendChild(H('div', { style: { marginTop: '8px' } }, 'Oder Datei laden: ', datei));
    var meld = H('div', { style: { marginTop: '10px' } });
    body.appendChild(meld);
    var dlg;
    var knopf = H('button', { class: 'btn primary', type: 'button', text: 'Hinzufügen', onclick: function () {
      leeren(meld);
      if (!ta.value.trim()) { meld.appendChild(meldungBox('fehler', 'Bitte Geräte eintragen oder eine Datei laden.')); return; }
      knopf.disabled = true;
      api('/api/abfrage/geraete/import', { method: 'POST', body: { text: ta.value } }).then(function (res) {
        var t = res.neu + ' Gerät(e) hinzugefügt, ' + res.vorhanden + ' waren schon vorhanden.';
        meld.appendChild(meldungBox(res.fehler.length ? 'fehler' : 'ok', t + (res.fehler.length ? ' Nicht übernommen:' : '')));
        if (res.fehler.length) meld.appendChild(H('ul', null, res.fehler.map(function (x) { return H('li', { text: x }); })));
        if (res.neu > 0) { dlg.addEventListener('close', fertig); }
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); }).then(function () { knopf.disabled = false; });
    } });
    dlg = dialog('Mehrere Geräte hinzufügen', body, [H('button', { class: 'btn', type: 'button', text: 'Schließen', onclick: function () { dlg.close(); } }), knopf]);
  }

  // ---------- Einstellungen > Standorte ----------
  function tabStandorte(host) {
    return api('/api/standorte').then(function (d) {
      var msg = H('div', { style: { margin: '8px 0' } });
      var neuLaden = function () { render(); };
      host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '12px' } },
        H('button', { class: 'btn primary', type: 'button', text: 'Standort hinzufügen', onclick: function () { standortDialog(null, neuLaden); } }),
        H('button', { class: 'btn', type: 'button', text: 'Liste importieren …', onclick: function () { standortImportDialog(neuLaden); } }),
        d.standorte.length ? H('button', { class: 'btn', type: 'button', text: 'Liste exportieren', onclick: function () {
          herunterladen('standorte.csv', ['Standortnummer;Name'].concat(d.standorte.map(function (sc) { return sc.nummer + ';' + sc.name; })).join('\r\n') + '\r\n');
        } }) : null));
      host.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Standorte fassen Geräte zusammen (z. B. Gebäude, Niederlassung oder Abteilung). Jedes Gerät wird über die Standortnummer einem Standort zugeordnet (Einstellungen > Geräte verwalten). Der Name darf sich ändern, die Zuordnung bleibt bestehen.' }));
      host.appendChild(msg);
      var cols = [
        { k: 'nummer', t: 'Standortnummer', v: function (sc) { return sc.nummer; } },
        { k: 'name', t: 'Name', v: function (sc) { return sc.name; } },
        { k: 'geraete', t: 'Geräte', num: true, suche: false, v: function (sc) { return sc.geraete; } },
        { k: 'akt', t: '', suche: false, nosort: true, r: function (sc) {
          return H('div', { class: 'aktionen' },
            H('button', { class: 'btn klein', type: 'button', text: 'Bearbeiten', onclick: function () { standortDialog(sc, neuLaden); } }),
            H('button', { class: 'btn klein gefahr', type: 'button', text: 'Löschen', onclick: function () {
              if (!window.confirm('Standort „' + sc.name + '“ (' + sc.nummer + ') löschen?')) return;
              leeren(msg);
              api('/api/standorte/' + sc.nummer, { method: 'DELETE', body: {} }).then(neuLaden).catch(function (e) { msg.appendChild(meldungBox('fehler', e.message)); });
            } }));
        } }
      ];
      host.appendChild(card('Standorte', d.standorte.length + (d.standorte.length === 1 ? ' Standort' : ' Standorte'),
        tabelle(cols, d.standorte, { sort: { k: 'name', dir: 'asc' }, suche: 'Standort suchen', max: 500, leer: 'Es sind noch keine Standorte angelegt. Mit „Standort hinzufügen“ oder „Liste importieren“ beginnen.' })));
    });
  }

  // ---------- Einstellungen: Zugriff (Mandanten: Standorte je AD-Gruppe) ----------
  function tabZugriff(host) {
    return Promise.all([api('/api/zugriff'), api('/api/einstellungen')]).then(function (r) {
      zeichneZugriff(host, r[0], textListe((r[1].werte || {})['server.admins'], /[\r\n;]+/));
    });
  }
  // Karte "Administratoren": Konten und Gruppen mit vollem Zugriff (Einstellung server.admins, dieselbe Liste wie unter Allgemein)
  function adminKarte(host, admins, neuZeichnen) {
    var msg = H('div');
    function speichere(liste) {
      leeren(msg);
      return api('/api/einstellungen', { method: 'PUT', body: { werte: { 'server.admins': liste.join('\n') } } }).then(function (r) {
        neuZeichnen(textListe((r.werte || {})['server.admins'], /[\r\n;]+/));
      }).catch(function (e) { msg.appendChild(meldungBox('fehler', e.message)); });
    }
    var body = H('div');
    if (!admins.length) {
      body.appendChild(H('div', { class: 'banner' }, H('b', { text: 'Die Liste ist leer. ' }), 'Dann gelten automatisch als Administratoren: Domänen- und Organisations-Administratoren, die lokalen Administratoren des Servers und das Konto, unter dem der Server läuft. Sobald hier ein Eintrag steht, gelten nur noch die eingetragenen Konten und Gruppen.'));
    } else {
      var ul = H('ul', { class: 'liste' });
      admins.forEach(function (a) {
        ul.appendChild(H('li', null, H('span', { class: 'wo', text: a }), H('span', { class: 'was' }),
          H('button', { class: 'btn klein gefahr', type: 'button', text: 'Entfernen', onclick: function () {
            if (!window.confirm('„' + a + '“ aus den Administratoren entfernen?' + (admins.length === 1 ? '\n\nDie Liste ist danach leer. Dann gelten wieder Domänen-Administratoren und lokale Administratoren des Servers.' : ''))) return;
            speichere(admins.filter(function (x) { return x !== a; }));
          } })));
      });
      body.appendChild(ul);
    }
    var neu = eingabe('text', '', { maxlength: 200, placeholder: 'Gruppe oder Konto, z. B. DOMÄNE\\Druck-Admins', 'aria-label': 'Gruppe oder Konto', style: { flex: '1', minWidth: '240px' } });
    var form = H('form', { class: 'zeile', style: { marginTop: '10px', gap: '8px', flexWrap: 'wrap' } }, neu, H('button', { class: 'btn', type: 'submit', text: 'Als Administrator hinzufügen' }));
    form.addEventListener('submit', function (e) {
      e.preventDefault();
      var t = neu.value.trim();
      if (!t) return;
      if (admins.some(function (x) { return x.toLowerCase() === t.toLowerCase(); })) { leeren(msg).appendChild(meldungBox('fehler', 'Dieser Eintrag steht schon in der Liste.')); return; }
      speichere(admins.concat([t]));
    });
    body.appendChild(form);
    body.appendChild(msg);
    body.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', marginTop: '8px' }, text: 'Name, DOMÄNE\\Name oder SID einer Gruppe oder eines Kontos. Administratoren sehen alle Standorte, die Benutzerstatistik und die Protokolle und dürfen alle Einstellungen ändern. Der Server verhindert, dass Sie sich selbst aussperren: Ihr eigenes Konto oder eine Ihrer Gruppen muss in der Liste bleiben.' }));
    host.appendChild(H('div', { class: 'grid' }, card('Administratoren', admins.length ? admins.length + (admins.length === 1 ? ' Eintrag' : ' Einträge') + ', voller Zugriff auf alle Standorte und Einstellungen' : 'Voller Zugriff auf alle Standorte und Einstellungen', body)));
  }
  function zeichneZugriff(host, d, admins) {
    leeren(host);
    admins = admins || [];
    var regeln = arr(d.regeln).map(function (r) { return { gruppe: r.gruppe, alle: !!r.alle, standorte: arr(r.standorte) }; });
    var standorte = arr(d.standorte), standortName = {};
    standorte.forEach(function (sc) { standortName[sc.nummer] = sc.name; });
    var msg = H('div', { style: { margin: '8px 0' } });
    function speichere(liste, dlg, meld) {
      // Standorte, die nicht mehr in der Standortliste stehen, entfallen beim Speichern
      var body = { regeln: liste.map(function (r) { return { gruppe: r.gruppe, alle: r.alle, standorte: r.alle ? [] : r.standorte.filter(function (n) { return standortName[n] !== undefined; }) }; }) };
      return api('/api/zugriff', { method: 'PUT', body: body }).then(function (neu) {
        if (dlg) dlg.close();
        zeichneZugriff(host, neu, admins);
      }).catch(function (e) { leeren(meld || msg).appendChild(meldungBox('fehler', e.message)); });
    }
    host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '12px' } },
      H('button', { class: 'btn primary', type: 'button', text: 'Gruppe hinzufügen', onclick: function () { zugriffDialog(null, regeln, standorte, speichere); } })));
    host.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Hier legen Sie fest, welche Gruppen aus dem Active Directory die Statistiken welcher Standorte sehen. Nur Mitglieder dieser Gruppen können sich anmelden; sie sehen in allen Dashboards, Listen und Exporten ausschließlich die Geräte ihrer Standorte. Gehört ein Konto zu mehreren Gruppen, sieht es die Standorte aller dieser Gruppen. Administratoren sehen immer alles und brauchen keinen Eintrag bei den Standorten; wer Administrator ist, legen Sie ebenfalls hier fest.' }));
    if (d.auth === 'Keine') host.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Die Anmeldung ist abgeschaltet (Startparameter -Auth Keine). ' }), 'Ohne Anmeldung kennt der Server keine Gruppen, die Regeln wirken deshalb nicht.'));
    else if (!regeln.length) host.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Es ist noch keine Gruppe eingetragen. ' }), 'Zurzeit können sich nur Administratoren anmelden.'));
    if (arr(d.loginGruppen).length) host.appendChild(H('div', { class: 'banner' }, H('b', { text: 'Zusätzliche Einschränkung aktiv: ' }), 'Unter ', H('a', { href: '#/einstellungen/anmeldung', text: 'Einstellungen > Anmeldung' }), ' ist die Liste „Zugelassene Gruppen“ gefüllt (' + arr(d.loginGruppen).join(', ') + '). Ein Konto muss dann auch dort einer Gruppe angehören. Wenn Sie den Zugriff nur hier steuern möchten, leeren Sie diese Liste.'));
    host.appendChild(msg);
    adminKarte(host, admins, function (neueAdmins) { zeichneZugriff(host, d, neueAdmins); });
    var cols = [
      { k: 'gruppe', t: 'Gruppe', v: function (r) { return r.gruppe; } },
      { k: 'standorte', t: 'Standorte', v: function (r) { return r.alle ? 'Alle Standorte' : r.standorte.map(function (n) { return (standortName[n] || '') + ' ' + n; }).join(' '); }, r: function (r) {
        if (r.alle) return H('span', null, H('b', { text: 'Alle Standorte' }), H('span', { class: 'muted', text: ' (auch Geräte ohne Standort)' }));
        return H('div', null, r.standorte.map(function (n) {
          return H('div', null, standortName[n] !== undefined ? standortName[n] : H('span', { class: 'muted', text: 'nicht mehr in der Standortliste' }), H('span', { class: 'muted', style: { fontSize: '12px' }, text: ' ' + n }));
        }));
      } },
      { k: 'n', t: 'Anzahl', num: true, suche: false, v: function (r) { return r.alle ? standorte.length : r.standorte.length; }, r: function (r) { return r.alle ? 'alle' : fmt(r.standorte.length); } },
      { k: 'akt', t: '', suche: false, nosort: true, r: function (r) {
        return H('div', { class: 'aktionen' },
          H('button', { class: 'btn klein', type: 'button', text: 'Bearbeiten', onclick: function () { zugriffDialog(r, regeln, standorte, speichere); } }),
          H('button', { class: 'btn klein gefahr', type: 'button', text: 'Löschen', onclick: function () {
            if (!window.confirm('Zugriff der Gruppe „' + r.gruppe + '“ löschen? Mitglieder, die keiner anderen eingetragenen Gruppe angehören, verlieren sofort den Zugriff.')) return;
            leeren(msg);
            speichere(regeln.filter(function (x) { return x !== r; }));
          } }));
      } }
    ];
    host.appendChild(card('Gruppen und ihre Standorte', regeln.length + (regeln.length === 1 ? ' Gruppe' : ' Gruppen'),
      tabelle(cols, regeln, { sort: { k: 'gruppe', dir: 'asc' }, suche: regeln.length > 8 ? 'Gruppe oder Standort suchen' : null, max: 500, leer: 'Noch keine Gruppe eingetragen. Mit „Gruppe hinzufügen“ beginnen.' })));
    host.appendChild(H('p', { class: 'muted', style: { fontSize: '12px' }, text: 'Die Gruppen eines Kontos liest der Server bei der Anmeldung (auch verschachtelte Gruppen). Eine neue Mitgliedschaft im Active Directory gilt deshalb ab der nächsten Anmeldung; Änderungen auf dieser Seite gelten sofort. Statt einer Gruppe lässt sich auch ein einzelnes Konto eintragen. Benutzerstatistik, Protokolle und Einstellungen bleiben Administratoren vorbehalten.' }));
  }
  function zugriffDialog(regel, regeln, standorte, speichere) {
    var neu = !regel;
    var form = H('form', { class: 'formular', style: { maxWidth: 'none' } });
    var gruppe = eingabe('text', neu ? '' : regel.gruppe, { required: true, maxlength: 200, placeholder: 'z. B. PrintStat-Standort-A', style: { width: '100%' } });
    form.appendChild(feld('Gruppe im Active Directory', gruppe, 'Name der Gruppe, DOMÄNE\\Name oder SID. Auch ein einzelnes Konto ist möglich. Der Name wird nicht im Active Directory geprüft, bitte genau so schreiben wie dort.'));
    var alle = checkbox(!neu && regel.alle, 'Alle Standorte (auch künftige und Geräte ohne Standort)');
    form.appendChild(feld('Umfang', alle.label, 'Für Gruppen, die alles sehen sollen, aber keine Administratoren sind.'));
    var gewaehlt = {};
    if (!neu) regel.standorte.forEach(function (n) { gewaehlt[n] = true; });
    var suche = H('input', { type: 'search', placeholder: 'Standort suchen', 'aria-label': 'Standort suchen', style: { width: '100%', marginBottom: '6px' } });
    var liste = H('div', { class: 'haken-liste' });
    var zahl = H('div', { class: 'muted', style: { fontSize: '12px', marginTop: '6px' } });
    function zaehle() { var n = standorte.filter(function (sc) { return gewaehlt[sc.nummer]; }).length; zahl.textContent = n + ' von ' + standorte.length + ' Standorten gewählt'; }
    function zeichne() {
      leeren(liste);
      var t = suche.value.trim().toLowerCase(), n = 0;
      standorte.forEach(function (sc) {
        if (t && (sc.name + ' ' + sc.nummer).toLowerCase().indexOf(t) < 0) return;
        n++;
        var box = H('input', { type: 'checkbox' });
        box.checked = !!gewaehlt[sc.nummer];
        box.disabled = alle.box.checked;
        box.addEventListener('change', function () { gewaehlt[sc.nummer] = box.checked; zaehle(); });
        liste.appendChild(H('label', null, box, H('span', null, sc.name, H('span', { class: 'muted', style: { fontSize: '12px' }, text: ' ' + sc.nummer + (sc.geraete ? ', ' + sc.geraete + (sc.geraete === 1 ? ' Gerät' : ' Geräte') : '') }))));
      });
      if (!n) liste.appendChild(H('div', { class: 'leer', text: standorte.length ? 'Kein Standort gefunden.' : 'Es sind noch keine Standorte angelegt (Einstellungen > Standorte).' }));
      zaehle();
    }
    suche.addEventListener('input', zeichne);
    alle.box.addEventListener('change', zeichne);
    var wahl = H('div', null, suche, liste,
      H('div', { class: 'aktionen', style: { marginTop: '6px' } },
        H('button', { class: 'btn klein', type: 'button', text: 'Alle angezeigten wählen', onclick: function () { var t = suche.value.trim().toLowerCase(); standorte.forEach(function (sc) { if (!t || (sc.name + ' ' + sc.nummer).toLowerCase().indexOf(t) >= 0) gewaehlt[sc.nummer] = true; }); zeichne(); } }),
        H('button', { class: 'btn klein', type: 'button', text: 'Auswahl leeren', onclick: function () { gewaehlt = {}; zeichne(); } })), zahl);
    form.appendChild(feld('Standorte', wahl, 'Die Mitglieder der Gruppe sehen nur die Geräte dieser Standorte.'));
    zeichne();
    var meld = H('div');
    form.appendChild(meld);
    var dlg;
    form.addEventListener('submit', function (e) {
      e.preventDefault(); leeren(meld);
      var name = gruppe.value.trim();
      var eintrag = { gruppe: name, alle: alle.box.checked, standorte: standorte.filter(function (sc) { return gewaehlt[sc.nummer]; }).map(function (sc) { return sc.nummer; }) };
      if (!name) { meld.appendChild(meldungBox('fehler', 'Bitte eine Gruppe eintragen.')); return; }
      if (!eintrag.alle && !eintrag.standorte.length) { meld.appendChild(meldungBox('fehler', 'Bitte mindestens einen Standort wählen oder „Alle Standorte“ anhaken.')); return; }
      if (regeln.some(function (x) { return x !== regel && x.gruppe.toLowerCase() === name.toLowerCase(); })) { meld.appendChild(meldungBox('fehler', 'Für diese Gruppe gibt es schon einen Eintrag. Bitte dort die Standorte ergänzen.')); return; }
      var neuListe = regeln.map(function (x) { return x === regel ? eintrag : x; });
      if (neu) neuListe.push(eintrag);
      speichere(neuListe, dlg, meld);
    });
    dlg = dialog(neu ? 'Gruppe hinzufügen' : 'Zugriff der Gruppe bearbeiten', form, [
      H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }),
      H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () { form.requestSubmit(); } })]);
  }

  function standortDialog(sc, fertig) {
    var neu = !sc;
    var form = H('form', { class: 'formular', style: { maxWidth: 'none' } });
    var nr = eingabe('text', neu ? '' : sc.nummer, { required: true, maxlength: 20, pattern: '[A-Za-z0-9][A-Za-z0-9._\\-]{0,19}', placeholder: 'z. B. 1001', style: { width: '180px' } });
    if (!neu) nr.readOnly = true;
    form.appendChild(feld('Standortnummer', nr, neu ? 'Bis zu 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich und Unterstrich. Die Standortnummer ist der feste Anker für die Zuordnung der Geräte und kann später nicht mehr geändert werden.' : 'Die Standortnummer kann nicht geändert werden. Bei einer falschen Nummer den Standort löschen und neu anlegen.'));
    var name = eingabe('text', neu ? '' : sc.name, { required: true, maxlength: 200, style: { width: '100%' } });
    form.appendChild(feld('Name', name, 'Der Name darf sich ändern, die Geräte bleiben dem Standort zugeordnet.'));
    var meld = H('div');
    form.appendChild(meld);
    var dlg;
    form.addEventListener('submit', function (e) {
      e.preventDefault(); leeren(meld);
      api('/api/standorte', { method: 'POST', body: { nummer: nr.value.trim(), name: name.value, neu: neu } }).then(function () { dlg.close(); fertig(); })
        .catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); });
    });
    dlg = dialog(neu ? 'Standort hinzufügen' : 'Standort bearbeiten', form, [
      H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }),
      H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () { form.requestSubmit(); } })]);
  }

  function standortImportDialog(fertig) {
    var body = H('div');
    body.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Ein Standort je Zeile: Standortnummer (bis zu 20 Zeichen), danach der Name, getrennt durch Semikolon, Tabulator oder Leerzeichen. Vorhandene Standortnummern bekommen den neuen Namen, die Geräte bleiben zugeordnet. Eine Kopfzeile „Standortnummer;Name“ und Zeilen mit # am Anfang werden ignoriert.' }));
    var ta = textbereich('', 12, '1001;Zentrale\n1002;Niederlassung Nord');
    var datei = H('input', { type: 'file', accept: '.txt,.csv,text/plain' });
    dateiInFeld(datei, ta);
    body.appendChild(ta);
    body.appendChild(H('div', { style: { marginTop: '8px' } }, 'Oder Datei laden: ', datei));
    var meld = H('div', { style: { marginTop: '10px' } });
    body.appendChild(meld);
    var dlg;
    var knopf = H('button', { class: 'btn primary', type: 'button', text: 'Importieren', onclick: function () {
      leeren(meld);
      if (!ta.value.trim()) { meld.appendChild(meldungBox('fehler', 'Bitte Standorte eintragen oder eine Datei laden.')); return; }
      knopf.disabled = true;
      api('/api/standorte/import', { method: 'POST', body: { text: ta.value } }).then(function (res) {
        var t = res.neu + ' Standort(n) hinzugefügt, ' + res.geaendert + ' umbenannt, ' + res.unveraendert + ' unverändert.';
        meld.appendChild(meldungBox(res.fehler.length ? 'fehler' : 'ok', t + (res.fehler.length ? ' Nicht übernommen:' : '')));
        if (res.fehler.length) meld.appendChild(H('ul', null, res.fehler.map(function (x) { return H('li', { text: x }); })));
        if (res.neu > 0 || res.geaendert > 0) dlg.addEventListener('close', fertig);
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); }).then(function () { knopf.disabled = false; });
    } });
    dlg = dialog('Standorte importieren', body, [H('button', { class: 'btn', type: 'button', text: 'Schließen', onclick: function () { dlg.close(); } }), knopf]);
  }

  // ---------- Einstellungen > SNMP-Profile ----------
  function profilVorlage() {
    return {
      Name: '', Beschreibung: '', Hersteller: '', Snmp: { Version: '1' },
      Geraet: { Seriennummer: ['1.3.6.1.2.1.43.5.1.1.17.1'], Modell: ['1.3.6.1.2.1.25.3.2.1.3.1', '1.3.6.1.2.1.1.1.0'], Name: ['1.3.6.1.2.1.1.5.0'], Standort: ['1.3.6.1.2.1.1.6.0'] },
      Zaehler: [{ Gruppe: 'haupt', Id: 'seiten_gesamt', Name: 'Seiten gesamt (prtMarkerLifeCount)', Oid: '1.3.6.1.2.1.43.10.2.1.4.1.1' }],
      Verbrauchsmaterial: [{ Tabelle: '1.3.6.1.2.1.43.11.1.1', TypSpalte: 5, BeschreibungSpalte: 6, MaximumSpalte: 8, FuellstandSpalte: 9 }]
    };
  }

  function erkennungText(def) {
    var e = def.Erkennung || {}, t = [];
    arr(e.SysObjectIdPrefix).forEach(function (o) { t.push('OID ' + o); });
    if (e.SysDescrRegex) t.push('sysDescr ' + e.SysDescrRegex);
    return t.join(', ');
  }

  function tabProfile(host) {
    return api('/api/abfrage/profile').then(function (d) {
      var liste = d.profile.map(function (p) { var o = {}; try { o = JSON.parse(p.definition) || {}; } catch (e) { o = {}; } p.def = o; return p; });
      var msg = H('div', { style: { margin: '8px 0' } });
      function neuLaden() { render(); }
      function verschiebe(i, richtung) {
        var j = i + richtung;
        if (j < 0 || j >= liste.length) return;
        var ids = liste.map(function (p) { return p.id; });
        var t = ids[i]; ids[i] = ids[j]; ids[j] = t;
        api('/api/abfrage/profile/reihenfolge', { method: 'POST', body: { ids: ids } }).then(neuLaden).catch(function (e) { leeren(msg).appendChild(meldungBox('fehler', e.message)); });
      }

      host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '8px' } },
        H('button', { class: 'btn primary', type: 'button', text: 'Neues Profil', onclick: function () { profilDialog(null, profilVorlage(), neuLaden); } }),
        H('button', { class: 'btn', type: 'button', text: 'Importieren …', onclick: function () { profilImportDialog(neuLaden); } }),
        H('button', { class: 'btn', type: 'button', text: 'Aus Observium …', title: 'Profil aus einer MIB des Observium MIB Browsers (mibs.observium.org) erzeugen', onclick: function () { observiumDialog(neuLaden); } }),
        H('button', { class: 'btn', type: 'button', text: 'Alle exportieren', onclick: function () {
          var defs = liste.map(function (p) { return p.def; });
          herunterladen('snmp_profile.json', JSON.stringify({ Profile: defs }, null, 2) + '\n', 'application/json;charset=utf-8');
        } })));
      host.appendChild(H('div', { class: 'banner' }, H('b', { text: 'So werden Profile verwendet. ' }),
        'Ein Profil legt fest, welche OIDs abgefragt werden (Gerätedaten, Zähler, Verbrauchsmaterial, Status, Papierfächer und Fehlermeldungen). Alles kommt per SNMP. Ist beim Gerät kein Profil gewählt, gilt das erste Profil in dieser Liste, dessen Erkennung (sysObjectID oder sysDescr) zum Gerät passt. Spezielle Modelle gehören deshalb VOR allgemeine Hersteller-Profile. Ein Profil ohne Erkennung wird nur verwendet, wenn es beim Gerät ausdrücklich gewählt ist; „Rückfallprofil“ gilt, wenn kein anderes passt.'));
      host.appendChild(msg);

      var cols = [
        { k: 'reihe', t: 'Reihenfolge', suche: false, nosort: true, r: function (p) {
          var i = liste.indexOf(p);
          return H('div', { class: 'aktionen' },
            H('button', { class: 'btn klein', type: 'button', text: '▲', 'aria-label': 'Nach oben', disabled: i === 0, onclick: function () { verschiebe(i, -1); } }),
            H('button', { class: 'btn klein', type: 'button', text: '▼', 'aria-label': 'Nach unten', disabled: i === liste.length - 1, onclick: function () { verschiebe(i, 1); } }));
        } },
        { k: 'name', t: 'Profil', v: function (p) { return p.name; }, r: function (p) {
          return H('div', null, H('b', { text: p.name }), p.def.Beschreibung ? H('div', { class: 'muted', style: { fontSize: '12px', maxWidth: '420px' }, text: p.def.Beschreibung }) : null);
        } },
        { k: 'hersteller', t: 'Hersteller', v: function (p) { return p.def.Hersteller || ''; } },
        { k: 'erkennung', t: 'Erkennung', v: function (p) { return erkennungText(p.def); }, r: function (p) {
          var t = erkennungText(p.def);
          return H('div', null, t ? H('span', { style: { wordBreak: 'break-word' }, text: t }) : H('span', { class: 'muted', text: 'keine (nur manuell wählbar)' }), p.def.Standard === true ? [' ', badge('warnung', 'Rückfall')] : null);
        } },
        { k: 'zaehler', t: 'Zähler', num: true, v: function (p) { return arr(p.def.Zaehler).length; } },
        { k: 'geraete', t: 'Geräte', num: true, v: function (p) { return p.geraete; } },
        { k: 'akt', t: '', suche: false, nosort: true, r: function (p) {
          return H('div', { class: 'aktionen' },
            H('button', { class: 'btn klein', type: 'button', text: 'Bearbeiten', onclick: function () { profilDialog(p, p.def, neuLaden); } }),
            H('button', { class: 'btn klein', type: 'button', text: 'Kopieren', onclick: function () {
              var k = JSON.parse(JSON.stringify(p.def)); k.Name = p.name + '-kopie'; profilDialog(null, k, neuLaden);
            } }),
            H('button', { class: 'btn klein gefahr', type: 'button', text: 'Löschen', onclick: function () {
              if (!window.confirm('Profil „' + p.name + '“ löschen?')) return;
              api('/api/abfrage/profile/' + p.id, { method: 'DELETE', body: {} }).then(neuLaden).catch(function (e) { leeren(msg).appendChild(meldungBox('fehler', e.message)); });
            } }));
        } }
      ];
      host.appendChild(card('SNMP-Profile', liste.length + (liste.length === 1 ? ' Profil' : ' Profile') + ' (Reihenfolge = Reihenfolge der Erkennung)', tabelle(cols, liste, { leer: 'Es sind noch keine Profile vorhanden. Mit „Neues Profil“ oder „Importieren“ (snmp_profile.json) beginnen.' })));
    });
  }

  function profilImportDialog(fertig) {
    var body = H('div');
    body.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Hier lässt sich der Inhalt einer snmp_profile.json (Eigenschaft „Profile“) oder ein einzelnes Profil als JSON einfügen oder als Datei laden.' }));
    var ta = textbereich('', 12, '{ "Profile": [ { "Name": "...", "Hersteller": "...", ... } ] }');
    var datei = H('input', { type: 'file', accept: '.json,application/json,text/plain' });
    dateiInFeld(datei, ta);
    body.appendChild(ta);
    body.appendChild(H('div', { style: { marginTop: '8px' } }, 'Oder Datei laden: ', datei));
    var ue = checkbox(false, 'Vorhandene Profile mit gleichem Namen überschreiben');
    body.appendChild(H('div', { style: { marginTop: '8px' } }, ue.label));
    var meld = H('div', { style: { marginTop: '10px' } });
    body.appendChild(meld);
    var dlg;
    var knopf = H('button', { class: 'btn primary', type: 'button', text: 'Importieren', onclick: function () {
      leeren(meld);
      if (!ta.value.trim()) { meld.appendChild(meldungBox('fehler', 'Bitte JSON einfügen oder eine Datei laden.')); return; }
      knopf.disabled = true;
      api('/api/abfrage/profile/import', { method: 'POST', body: { text: ta.value, ueberschreiben: ue.box.checked } }).then(function (res) {
        meld.appendChild(meldungBox(res.fehler.length ? 'fehler' : 'ok', res.neu + ' neu, ' + res.geaendert + ' überschrieben, ' + res.uebersprungen + ' übersprungen (schon vorhanden)' + (res.fehler.length ? '. Nicht übernommen:' : '.')));
        if (res.fehler.length) meld.appendChild(H('ul', null, res.fehler.map(function (x) { return H('li', { text: x }); })));
        if (res.neu + res.geaendert > 0) dlg.addEventListener('close', fertig);
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); }).then(function () { knopf.disabled = false; });
    } });
    dlg = dialog('Profile importieren', body, [H('button', { class: 'btn', type: 'button', text: 'Schließen', onclick: function () { dlg.close(); } }), knopf]);
  }

  // ---------- SNMP-Profile aus dem Observium MIB Browser ----------
  var OBS_ROLLEN = [['', '- nicht verwenden'], ['seriennummer', 'Seriennummer'], ['modell', 'Modell'], ['name', 'Gerätename'], ['standort', 'Standort'], ['zaehler', 'Zähler (Haupt)'], ['zaehler_senden', 'Zähler (Senden/Scan)']];
  var OBS_TAB_ROLLEN = [['', '- nicht verwenden'], ['zaehler', 'Zähler (Haupt)'], ['zaehler_senden', 'Zähler (Senden/Scan)'], ['material', 'Verbrauchsmaterial']];

  function observiumDialog(fertig) {
    var st = null;                 // Ergebnis der letzten Auswertung
    var zusatzErkennung = '';      // Herstellerkennung eines Geräts ohne Profil (aus der Fehlermeldung)
    var dlg;
    var felder = {};

    function fs(titel, hilfe, inhalt) {
      return H('fieldset', { class: 'abschnitt' }, H('legend', { text: titel }), hilfe ? H('p', { class: 'muted', style: { margin: '0 0 8px' }, text: hilfe }) : null, inhalt);
    }
    function rf(label, control, hilfe) {
      var id = nextId('of'); control.id = id;
      return H('div', { class: 'rf' }, H('label', { for: id, text: label }), control, hilfe ? H('div', { class: 'hilfe', text: hilfe }) : null);
    }

    var body = H('div');
    body.appendChild(H('p', { class: 'ink2', style: { marginTop: 0 }, text: 'Liest die Objekte einer MIB aus dem Observium MIB Browser (mibs.observium.org) und schlägt daraus ein SNMP-Profil vor: Seriennummer, Modell, Zähler und Verbrauchsmaterial. Den Vorschlag können Sie hier anpassen und danach im Profil-Editor prüfen, mit einem Gerät testen und speichern. Der Server ruft die Seiten von Observium ab (Internetzugang, ggf. Proxy unter Einstellungen > Abfrage).' }));

    // Geräte ohne passendes Profil
    var fehlHost = H('div');
    body.appendChild(fehlHost);

    // Suche, direkte Eingabe, Text
    var sucheEin = eingabe('text', '', { placeholder: 'z. B. canon, kyocera, ricoh, printer', maxlength: 100, style: { width: '100%', maxWidth: '300px' } });
    var sucheErg = H('div', { style: { marginTop: '8px' } });
    var knopfSuche = H('button', { class: 'btn', type: 'button', text: 'Suchen' });
    var mibEin = eingabe('text', '', { placeholder: 'z. B. CANON-MIB oder https://mibs.observium.org/mib/Printer-MIB/', maxlength: 200, style: { width: '100%', maxWidth: '460px' } });
    var knopfMib = H('button', { class: 'btn', type: 'button', text: 'Auswerten' });
    var textEin = textbereich('', 6, 'Tabelle „Objects“ der MIB-Seite einfügen: je Zeile Name, Syntax und OID');
    textEin.style.fontFamily = 'ui-monospace, Consolas, monospace';
    var textName = eingabe('text', '', { placeholder: 'Name der MIB (optional)', maxlength: 100, style: { width: '260px' } });
    var knopfText = H('button', { class: 'btn', type: 'button', text: 'Text auswerten' });

    body.appendChild(fs('MIB suchen', 'Sucht in der Liste aller MIBs von Observium (Name, Hersteller, Kurzbeschreibung). Beim ersten Mal wird die Liste geladen.',
      H('div', null, H('div', { class: 'aktionen' }, sucheEin, knopfSuche), sucheErg)));
    body.appendChild(fs('MIB direkt angeben', 'Name der MIB (Groß-/Kleinschreibung wie bei Observium) oder Adresse der MIB-Seite.', H('div', { class: 'aktionen' }, mibEin, knopfMib)));
    body.appendChild(H('details', { style: { marginBottom: '14px' } }, H('summary', { text: 'Server erreicht Observium nicht? Text der MIB-Seite einfügen' }),
      H('p', { class: 'muted', text: 'MIB-Seite im Browser öffnen, die Tabelle „Objects“ markieren, kopieren und hier einfügen. Die Seite wird dann nicht vom Server abgerufen.' }), textEin, H('div', { class: 'aktionen', style: { marginTop: '6px' } }, textName, knopfText)));

    var meld = H('div', { style: { marginTop: '8px' } });
    var ergHost = H('div');
    body.appendChild(meld);
    body.appendChild(ergHost);

    function sperre(an) { knopfSuche.disabled = an; knopfMib.disabled = an; knopfText.disabled = an; }

    function suchen() {
      var q = sucheEin.value.trim();
      leeren(sucheErg);
      if (q.length < 2) { sucheErg.appendChild(meldungBox('fehler', 'Bitte mindestens 2 Zeichen eingeben.')); return; }
      knopfSuche.disabled = true;
      sucheErg.appendChild(H('div', { class: 'muted', text: 'Suche läuft (beim ersten Mal wird die MIB-Liste geladen, das kann etwas dauern) ...' }));
      api('/api/abfrage/observium/suche?q=' + enc(q)).then(function (d) {
        leeren(sucheErg);
        if (!d.mibs.length) { sucheErg.appendChild(H('div', { class: 'leer', text: 'Keine MIB gefunden. Anderen Suchbegriff versuchen oder den MIB-Namen direkt angeben.' })); return; }
        var t = H('table', { class: 'tabelle eng' });
        d.mibs.forEach(function (m) {
          t.appendChild(H('tr', null,
            H('td', null, H('b', { text: m.name })),
            H('td', { class: 'muted', text: m.hersteller }),
            H('td', { class: 'muted', style: { maxWidth: '320px' }, text: m.text }),
            H('td', null, H('button', { class: 'btn klein', type: 'button', text: 'Auswerten', onclick: function () { mibEin.value = m.name; auswerten({ mib: m.name }); } }))));
        });
        sucheErg.appendChild(H('div', { class: 'tabellenansicht tabelle-rahmen', style: { maxHeight: '220px', overflow: 'auto' } }, t));
      }).catch(function (e) { leeren(sucheErg).appendChild(meldungBox('fehler', e.message)); }).then(function () { knopfSuche.disabled = false; });
    }
    knopfSuche.addEventListener('click', suchen);
    sucheEin.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); suchen(); } });
    knopfMib.addEventListener('click', function () {
      if (!mibEin.value.trim()) { leeren(meld).appendChild(meldungBox('fehler', 'Bitte den Namen einer MIB oder die Adresse der MIB-Seite angeben.')); return; }
      auswerten({ mib: mibEin.value.trim() });
    });
    mibEin.addEventListener('keydown', function (e) { if (e.key === 'Enter') { e.preventDefault(); knopfMib.click(); } });
    knopfText.addEventListener('click', function () {
      if (!textEin.value.trim()) { leeren(meld).appendChild(meldungBox('fehler', 'Bitte den Text der MIB-Seite einfügen.')); return; }
      auswerten({ text: textEin.value, mib: textName.value.trim() });
    });

    api('/api/abfrage/observium/fehlend').then(function (d) {
      if (!d.geraete.length) return;
      var kasten = H('div', { class: 'banner warn' }, H('b', { text: 'Geräte ohne passendes Profil: ' }), 'Bei diesen Geräten hat die automatische Profilwahl nichts gefunden. Mit dem Suchbegriff lässt sich die passende MIB suchen.');
      d.geraete.forEach(function (g) {
        var m = /^(1\.3\.6\.1\.4\.1\.\d+)/.exec(String(g.sysObjectId || '').replace(/^\./, ''));
        var zeile = H('div', { style: { marginTop: '6px' } }, g.geraete.join(', ') + ' (sysObjectID ' + (g.sysObjectId || '?') + (g.sysDescr ? ', sysDescr „' + g.sysDescr + '“' : '') + ') ');
        if (g.suche) zeile.appendChild(H('button', { class: 'btn klein', type: 'button', text: '„' + g.suche + '“ suchen', onclick: function () { sucheEin.value = g.suche; zusatzErkennung = m ? m[1] : ''; suchen(); } }));
        kasten.appendChild(zeile);
      });
      fehlHost.appendChild(kasten);
    }).catch(function () { });

    function auswerten(daten) {
      leeren(meld); leeren(ergHost);
      ergHost.appendChild(H('div', { class: 'muted', text: 'Die MIB wird geladen und ausgewertet ...' }));
      sperre(true);
      api('/api/abfrage/observium/auswerten', { method: 'POST', body: daten }).then(zeige)
        .catch(function (e) { st = null; knopfEditor.disabled = true; knopfSpeichern.disabled = true; leeren(ergHost).appendChild(meldungBox('fehler', e.message)); })
        .then(function () { sperre(false); });
    }

    function spaltenName(t, nr) {
      var s = t.spalten.filter(function (x) { return x.nr === nr; })[0];
      return s ? 'Spalte ' + nr + ' (' + s.name + ')' : '-';
    }

    var zusammen = H('div', { style: { margin: '8px 0' } });
    function zusammenfassung() {
      if (!st) return;
      var z = { seriennummer: 0, modell: 0, name: 0, standort: 0, zaehler: 0, material: 0 };
      st.einzel.forEach(function (e) {
        if (e.rolle === 'zaehler' || e.rolle === 'zaehler_senden') z.zaehler++;
        else if (e.rolle) z[e.rolle]++;
      });
      st.tabellen.forEach(function (t) {
        if (t.rolle === 'zaehler' || t.rolle === 'zaehler_senden') z.zaehler++;
        else if (t.rolle === 'material') z.material++;
      });
      leeren(zusammen);
      zusammen.appendChild(H('div', { class: 'muted', text: 'Zugeordnet: Seriennummer ' + z.seriennummer + ', Modell ' + z.modell + ', Name ' + z.name + ', Standort ' + z.standort + ', Zähler ' + z.zaehler + ', Verbrauchsmaterial ' + z.material + '. Für Seriennummer, Modell, Name und Standort werden zusätzlich die Standardwerte aus MIB-II und Printer-MIB als Rückfall eingetragen.' }));
      if (!z.zaehler) zusammen.appendChild(meldungBox('fehler', 'Es ist noch kein Zähler zugeordnet. Ein Profil braucht mindestens einen Zähler (z. B. eine Seitenzahl). Im Filter nach „count“, „page“ oder „total“ suchen.'));
    }

    var knopfEditor, knopfSpeichern;

    function zeige(res) {
      st = res;
      res.einzel.forEach(function (e) { e.rolle = e.rolle || ''; });
      leeren(ergHost);
      var name = res.mib.toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 100) || 'profil';
      var erk = res.erkennung.slice();
      if (!erk.length && zusatzErkennung) erk.push(zusatzErkennung);
      felder.name = eingabe('text', name, { maxlength: 100, style: { width: '100%' } });
      felder.hersteller = eingabe('text', res.hersteller, { maxlength: 50, style: { width: '100%' } });
      felder.erkennung = textbereich(erk.join('\n'), 2, '1.3.6.1.4.1.1602');

      ergHost.appendChild(H('h3', { text: 'MIB ' + res.mib, style: { margin: '4px 0 6px', fontSize: '15px' } }));
      ergHost.appendChild(H('div', { class: 'muted', style: { marginBottom: '8px' }, text: res.anzahl + ' Objekte gelesen, ' + res.einzel.length + ' Einzelwerte und ' + res.tabellen.length + ' auswertbare Tabellen erkannt' + (res.abgeschnitten ? ' (Liste gekürzt)' : '') + '. Die Vorbelegung ist ein Vorschlag nach den Objektnamen; bitte prüfen.' }));
      ergHost.appendChild(fs('Profil', null, H('div', { class: 'raster' },
        rf('Name *', felder.name, 'Buchstaben, Ziffern, Punkt, Unterstrich, Minus.'),
        rf('Hersteller *', felder.hersteller, 'Wird als Hersteller in der Datenbank gespeichert.'),
        rf('Automatische Erkennung (sysObjectID beginnt mit)', felder.erkennung, 'Eine OID je Zeile. Leer = das Profil wird nur verwendet, wenn es beim Gerät ausdrücklich gewählt ist. Ein neues Profil steht am Ende der Liste; frühere Profile gehen vor.'))));

      // Einzelwerte
      var filter = eingabe('text', '', { placeholder: 'Objekte filtern (Name, OID, Syntax), z. B. serial, page, count', maxlength: 60, style: { width: '100%', maxWidth: '420px' } });
      var tabHost = H('div');
      function zeichneEinzel() {
        leeren(tabHost);
        var q = filter.value.trim().toLowerCase();
        var zeilen = res.einzel.filter(function (e) {
          if (e.rolle) return true;
          return q.length >= 2 && (e.name.toLowerCase().indexOf(q) >= 0 || e.oid.indexOf(q) >= 0 || String(e.syntax).toLowerCase().indexOf(q) >= 0);
        });
        if (!zeilen.length) { tabHost.appendChild(H('div', { class: 'leer', text: 'Kein Objekt vorbelegt. Mit dem Filter nach Objekten suchen.' })); return; }
        var zeigen = zeilen.slice(0, 150);
        var t = H('table', { class: 'tabelle eng' });
        t.appendChild(H('thead', null, H('tr', null, H('th', { text: 'Objekt' }), H('th', { text: 'OID (mit Index)' }), H('th', { text: 'Verwendung' }))));
        var tb = H('tbody');
        zeigen.forEach(function (e) {
          var oid = eingabe('text', e.oid, { 'aria-label': 'OID von ' + e.name, style: { width: '100%', minWidth: '240px', fontFamily: 'ui-monospace, Consolas, monospace' } });
          oid.addEventListener('input', function () { e.oid = oid.value.trim(); });
          var sel = auswahl(OBS_ROLLEN, e.rolle);
          sel.setAttribute('aria-label', 'Verwendung von ' + e.name);
          sel.addEventListener('change', function () { e.rolle = sel.value; zusammenfassung(); });
          var info = String(e.syntax || '') + (e.spalte ? ' - Tabellenspalte von ' + e.tabelle + ', Zeilenindex prüfen' : '');
          tb.appendChild(H('tr', null,
            H('td', null, H('b', { text: e.name }), H('div', { class: 'muted', style: { fontSize: '12px' }, text: info })),
            H('td', null, oid),
            H('td', null, sel)));
        });
        t.appendChild(tb);
        tabHost.appendChild(H('div', { class: 'tabellenansicht tabelle-rahmen', style: { maxHeight: '320px', overflow: 'auto' } }, t));
        if (zeilen.length > zeigen.length) tabHost.appendChild(H('div', { class: 'muted', text: 'Es werden die ersten ' + zeigen.length + ' von ' + zeilen.length + ' Objekten gezeigt. Den Filter weiter eingrenzen.' }));
      }
      filter.addEventListener('input', zeichneEinzel);
      ergHost.appendChild(fs('Einzelwerte', 'Skalare Objekte enden auf .0. Bei Tabellenspalten ist der Zeilenindex der Standardwert (.1 bzw. .1.1) und kann je Gerät abweichen; im Zweifel mit einem SNMP-Walk und dem Test im Profil-Editor prüfen.', H('div', null, H('div', { style: { marginBottom: '6px' } }, filter), tabHost)));
      zeichneEinzel();

      // Tabellen
      var tabellenInhalt;
      if (!res.tabellen.length) tabellenInhalt = H('div', { class: 'leer', text: 'Keine Tabelle gefunden, aus der sich Zähler oder Verbrauchsmaterial bilden lässt.' });
      else {
        var tt = H('table', { class: 'tabelle eng' });
        tt.appendChild(H('thead', null, H('tr', null, H('th', { text: 'Tabelle' }), H('th', { text: 'Spalten' }), H('th', { text: 'Verwendung' }))));
        var tbb = H('tbody');
        res.tabellen.forEach(function (t) {
          var sel = auswahl(OBS_TAB_ROLLEN, t.rolle);
          sel.setAttribute('aria-label', 'Verwendung von ' + t.name);
          Array.prototype.forEach.call(sel.options, function (o) {
            if ((o.value === 'zaehler' || o.value === 'zaehler_senden') && !t.zaehler.wert) o.disabled = true;
            if (o.value === 'material' && !t.material.fuell) o.disabled = true;
          });
          sel.addEventListener('change', function () { t.rolle = sel.value; zusammenfassung(); });
          var teile = [];
          if (t.zaehler.wert) teile.push('Zähler: Zählerstand ' + spaltenName(t, t.zaehler.wert) + (t.zaehler.name ? ', Name ' + spaltenName(t, t.zaehler.name) : ''));
          if (t.material.fuell) teile.push('Material: Füllstand ' + spaltenName(t, t.material.fuell) + (t.material.max ? ', Maximum ' + spaltenName(t, t.material.max) : '') + (t.material.beschreibung ? ', Beschreibung ' + spaltenName(t, t.material.beschreibung) : '') + (t.material.typ ? ', Typ ' + spaltenName(t, t.material.typ) : ''));
          tbb.appendChild(H('tr', null,
            H('td', null, H('b', { text: t.name }), H('div', { class: 'muted', style: { fontSize: '12px', fontFamily: 'ui-monospace, Consolas, monospace' }, text: t.oid })),
            H('td', { class: 'muted', style: { fontSize: '12px' } }, teile.map(function (x) { return H('div', { text: x }); })),
            H('td', null, sel)));
        });
        tt.appendChild(tbb);
        tabellenInhalt = H('div', { class: 'tabellenansicht tabelle-rahmen', style: { maxHeight: '260px', overflow: 'auto' } }, tt);
      }
      ergHost.appendChild(fs('Tabellen', 'Eine Tabelle liefert mehrere Zähler (jede Zeile einer) oder das Verbrauchsmaterial. Die Spalten wurden nach den Namen zugeordnet und lassen sich im Profil-Editor ändern.', tabellenInhalt));
      ergHost.appendChild(zusammen);
      zusammenfassung();
      knopfEditor.disabled = false;
      knopfSpeichern.disabled = false;
      if (ergHost.scrollIntoView) ergHost.scrollIntoView({ block: 'start' });
    }

    function erzeugen(speichern) {
      if (!st) return;
      leeren(meld);
      var v = {
        name: felder.name.value.trim(),
        hersteller: felder.hersteller.value.trim(),
        erkennung: textListe(felder.erkennung.value, /[\r\n,;\s]+/),
        einzel: st.einzel.filter(function (e) { return e.rolle; }).map(function (e) { return { name: e.name, oid: e.oid, rolle: e.rolle }; }),
        tabellen: st.tabellen.filter(function (t) { return t.rolle; }).map(function (t) { return { name: t.name, oid: t.oid, rolle: t.rolle, zaehler: t.zaehler, material: t.material }; })
      };
      knopfEditor.disabled = true; knopfSpeichern.disabled = true;
      api('/api/abfrage/observium/profil', { method: 'POST', body: { mib: st.mib, vorschlag: v, speichern: speichern } }).then(function (r) {
        var def = JSON.parse(r.definition);
        dlg.close();
        if (speichern) fertig();
        else profilDialog(null, def, fertig, r.pruefung ? 'Das Profil ist noch unvollständig: ' + r.pruefung : '');
      }).catch(function (e) {
        meld.appendChild(meldungBox('fehler', e.message));
        knopfEditor.disabled = false; knopfSpeichern.disabled = false;
        if (meld.scrollIntoView) meld.scrollIntoView({ block: 'nearest' });
      });
    }

    knopfEditor = H('button', { class: 'btn primary', type: 'button', text: 'Im Profil-Editor öffnen', disabled: true, onclick: function () { erzeugen(false); } });
    knopfSpeichern = H('button', { class: 'btn', type: 'button', text: 'Direkt speichern', disabled: true, title: 'Speichert das Profil ohne den Editor zu öffnen', onclick: function () { erzeugen(true); } });
    dlg = dialog('Profil aus Observium erzeugen', body, [H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }), knopfSpeichern, knopfEditor]);
    dlg.classList.add('breit');
  }

  // Editor fuer ein Profil. p: gespeichertes Profil (mit id) oder null fuer ein neues, def: Definition.
  function profilDialog(p, def, fertig, hinweis) {
    var neu = !p;
    var orig = JSON.parse(JSON.stringify(def || {}));
    var wurzel = H('div');
    var f = {};            // Eingabefelder der festen Abschnitte
    var zl = [];           // Zähler (Modell)
    var vm = [];           // Verbrauchsmaterial (Modell)
    var jsonModus = false;
    var jsonFeld = null;
    var meld = H('div'), testBox = H('div');

    function sv(x) { return x === null || x === undefined ? '' : String(x); }
    function namenText(o) { return o && typeof o === 'object' ? Object.keys(o).map(function (k) { return k + '=' + o[k]; }).join('\n') : ''; }
    function zaehlerAusDef(z) {
      return { typ: z.Tabelle ? 'tabelle' : 'einzel', orig: z, Gruppe: z.Gruppe || 'haupt', Tabelle: sv(z.Tabelle), WertSpalte: sv(z.WertSpalte), NameSpalte: sv(z.NameSpalte), IdSpalte: sv(z.IdSpalte),
        Nur: arr(z.Nur).join(', '), Ohne: arr(z.Ohne).join(', '), Namen: namenText(z.Namen), Oid: sv(z.Oid), Id: sv(z.Id), Name: sv(z.Name) };
    }
    function zahlOderText(t) { var s = String(t).trim(); return /^\d+$/.test(s) ? Number(s) : s; }
    function zaehlerZuDef(e) {
      var o = JSON.parse(JSON.stringify(e.orig || {}));
      ['Gruppe', 'Tabelle', 'WertSpalte', 'NameSpalte', 'IdSpalte', 'Nur', 'Ohne', 'Namen', 'Oid', 'Id', 'Name'].forEach(function (k) { delete o[k]; });
      o.Gruppe = e.Gruppe || 'haupt';
      if (e.typ === 'tabelle') {
        o.Tabelle = e.Tabelle.trim();
        if (String(e.WertSpalte).trim() !== '') o.WertSpalte = zahlOderText(e.WertSpalte);
        if (String(e.NameSpalte).trim() !== '') o.NameSpalte = zahlOderText(e.NameSpalte);
        if (String(e.IdSpalte).trim() !== '') o.IdSpalte = zahlOderText(e.IdSpalte);
        var nur = textListe(e.Nur), ohne = textListe(e.Ohne);
        if (nur.length) o.Nur = nur;
        if (ohne.length) o.Ohne = ohne;
        var namen = {}, n = 0;
        textListe(e.Namen, /[\r\n]+/).forEach(function (z) { var i = z.indexOf('='); if (i > 0) { namen[z.slice(0, i).trim()] = z.slice(i + 1).trim(); n++; } });
        if (n) o.Namen = namen;
      }
      else {
        o.Oid = e.Oid.trim();
        if (e.Id.trim()) o.Id = e.Id.trim();
        if (e.Name.trim()) o.Name = e.Name.trim();
      }
      return o;
    }
    function materialAusDef(m) {
      return { orig: m, Tabelle: sv(m.Tabelle), BeschreibungSpalte: sv(m.BeschreibungSpalte), TypSpalte: sv(m.TypSpalte), FuellstandSpalte: sv(m.FuellstandSpalte), MaximumSpalte: sv(m.MaximumSpalte), Art: sv(m.Art) };
    }
    function materialZuDef(m) {
      var o = JSON.parse(JSON.stringify(m.orig || {}));
      ['Tabelle', 'BeschreibungSpalte', 'TypSpalte', 'FuellstandSpalte', 'MaximumSpalte', 'Art'].forEach(function (k) { delete o[k]; });
      o.Tabelle = m.Tabelle.trim();
      ['FuellstandSpalte', 'BeschreibungSpalte', 'TypSpalte', 'MaximumSpalte'].forEach(function (k) { if (String(m[k]).trim() !== '') o[k] = zahlOderText(m[k]); });
      if (m.Art) o.Art = m.Art;
      return o;
    }

    function leer(o) { return o === '' || o === null || o === undefined || (Array.isArray(o) && !o.length); }
    function baueDef() {
      var o = JSON.parse(JSON.stringify(orig));
      ['Name', 'Beschreibung', 'Hersteller', 'Erkennung', 'Standard', 'Snmp', 'Web', 'Geraet', 'Zaehler', 'Verbrauchsmaterial'].forEach(function (k) { delete o[k]; });
      var res = { Name: f.name.value.trim() };
      if (f.beschreibung.value.trim()) res.Beschreibung = f.beschreibung.value.trim();
      res.Hersteller = f.hersteller.value.trim();
      var er = {};
      var pre = textListe(f.prefix.value, /[\r\n,;\s]+/);
      if (pre.length) er.SysObjectIdPrefix = pre;
      if (f.regex.value.trim()) er.SysDescrRegex = f.regex.value.trim();
      if (Object.keys(er).length) res.Erkennung = er;
      if (f.rueckfall.checked) res.Standard = true;
      var sn = {};
      if (f.snVersion.value) sn.Version = f.snVersion.value;
      if (f.snCommunity.value.trim()) sn.Community = f.snCommunity.value.trim();
      ['snPort:Port', 'snZeit:TimeoutMs', 'snWdh:Wiederholungen'].forEach(function (x) { var p2 = x.split(':'); if (f[p2[0]].value.trim() !== '') sn[p2[1]] = Number(f[p2[0]].value); });
      if (Object.keys(sn).length) res.Snmp = sn;
      var ge = {};
      ['Seriennummer', 'Modell', 'Name', 'Standort', 'Produkt'].forEach(function (k) { var l = textListe(f['g' + k].value, /[\r\n,;\s]+/); if (l.length) ge[k] = l; });
      if (Object.keys(ge).length) res.Geraet = ge;
      res.Zaehler = zl.map(zaehlerZuDef);
      if (vm.length) res.Verbrauchsmaterial = vm.map(materialZuDef);
      Object.keys(o).forEach(function (k) { res[k] = o[k]; });
      return res;
    }

    function rasterFeld(label, control, hilfe) {
      var id = nextId('pf'); control.id = id;
      return H('div', { class: 'rf' }, H('label', { for: id, text: label }), control, hilfe ? H('div', { class: 'hilfe', text: hilfe }) : null);
    }
    function abschnitt(titel, hilfe, inhalt) {
      return H('fieldset', { class: 'abschnitt' }, H('legend', { text: titel }), hilfe ? H('p', { class: 'muted', style: { margin: '0 0 8px' }, text: hilfe }) : null, inhalt);
    }
    function modellFeld(modell, key, typ, opt) {
      var inp = eingabe(typ || 'text', modell[key], opt);
      inp.addEventListener('input', function () { modell[key] = inp.value; });
      return inp;
    }

    function zaehlerBlock(e, i) {
      var kopf = H('div', { class: 'aktionen', style: { justifyContent: 'space-between', marginBottom: '6px' } },
        H('b', { text: 'Zähler ' + (i + 1) }),
        H('div', { class: 'aktionen' },
          H('button', { class: 'btn klein', type: 'button', text: '▲', disabled: i === 0, 'aria-label': 'Nach oben', onclick: function () { var t = zl[i - 1]; zl[i - 1] = zl[i]; zl[i] = t; zeichneZaehler(); } }),
          H('button', { class: 'btn klein', type: 'button', text: '▼', disabled: i === zl.length - 1, 'aria-label': 'Nach unten', onclick: function () { var t = zl[i + 1]; zl[i + 1] = zl[i]; zl[i] = t; zeichneZaehler(); } }),
          H('button', { class: 'btn klein gefahr', type: 'button', text: 'Entfernen', onclick: function () { zl.splice(i, 1); zeichneZaehler(); } })));
      var typ = auswahl([['tabelle', 'Tabelle (mehrere Zähler)'], ['einzel', 'Einzelwert (eine OID)']], e.typ);
      typ.addEventListener('change', function () { e.typ = typ.value; zeichneZaehler(); });
      var gruppe = auswahl([['haupt', 'Hauptzähler'], ['senden', 'Senden / Scan']], e.Gruppe);
      gruppe.addEventListener('change', function () { e.Gruppe = gruppe.value; });
      var raster = H('div', { class: 'raster' }, rasterFeld('Art', typ), rasterFeld('Gruppe', gruppe));
      if (e.typ === 'tabelle') {
        raster.appendChild(rasterFeld('Tabelle (OID des Eintrags, ohne Spalte)', modellFeld(e, 'Tabelle', 'text', { placeholder: '1.3.6.1.4.1.1602.1.11.1.4.1' })));
        raster.appendChild(rasterFeld('Spalte Zählerstand *', modellFeld(e, 'WertSpalte', 'number', { min: 1, placeholder: '4' })));
        raster.appendChild(rasterFeld('Spalte Name', modellFeld(e, 'NameSpalte', 'number', { min: 1, placeholder: '3' }), 'Optional'));
        raster.appendChild(rasterFeld('Spalte Kennung', modellFeld(e, 'IdSpalte', 'number', { min: 1 }), 'Optional, sonst der Zeilenindex'));
        raster.appendChild(rasterFeld('Nur diese Kennungen', modellFeld(e, 'Nur', 'text', { placeholder: '101, 102' }), 'Optional, durch Komma getrennt'));
        raster.appendChild(rasterFeld('Diese Kennungen weglassen', modellFeld(e, 'Ohne', 'text', { placeholder: '701' }), 'Optional'));
        var nm = textbereich(e.Namen, 3, '101=Gesamt 1\n102=Gesamt 2');
        nm.addEventListener('input', function () { e.Namen = nm.value; });
        raster.appendChild(rasterFeld('Eigene Namen', nm, 'Optional, eine Zeile je Zähler: Kennung=Name'));
      }
      else {
        raster.appendChild(rasterFeld('OID *', modellFeld(e, 'Oid', 'text', { placeholder: '1.3.6.1.2.1.43.10.2.1.4.1.1' })));
        raster.appendChild(rasterFeld('Kennung', modellFeld(e, 'Id', 'text', { placeholder: 'seiten_gesamt' }), 'Optional, sonst die OID'));
        raster.appendChild(rasterFeld('Name', modellFeld(e, 'Name', 'text', { placeholder: 'Seiten gesamt' })));
      }
      return H('div', { class: 'eintrag' }, kopf, raster);
    }
    var zaehlerHost = H('div'), materialHost = H('div');
    function zeichneZaehler() {
      leeren(zaehlerHost);
      zl.forEach(function (e, i) { zaehlerHost.appendChild(zaehlerBlock(e, i)); });
      if (!zl.length) zaehlerHost.appendChild(H('div', { class: 'leer', text: 'Noch kein Zähler. Mindestens ein Zähler ist nötig.' }));
    }
    function zeichneMaterial() {
      leeren(materialHost);
      vm.forEach(function (m, i) {
        var kopf = H('div', { class: 'aktionen', style: { justifyContent: 'space-between', marginBottom: '6px' } }, H('b', { text: 'Verbrauchsmaterial ' + (i + 1) }),
          H('button', { class: 'btn klein gefahr', type: 'button', text: 'Entfernen', onclick: function () { vm.splice(i, 1); zeichneMaterial(); } }));
        var art = auswahl([['', 'Aus der Typ-Spalte ableiten'], ['Toner', 'Toner'], ['Resttoner', 'Resttoner'], ['Trommel', 'Trommel'], ['Entwickler', 'Entwickler'], ['Fixiereinheit', 'Fixiereinheit'], ['Reinigungseinheit', 'Reinigungseinheit'], ['Transfereinheit', 'Transfereinheit'], ['Sonstiges', 'Sonstiges']], m.Art);
        art.addEventListener('change', function () { m.Art = art.value; });
        materialHost.appendChild(H('div', { class: 'eintrag' }, kopf, H('div', { class: 'raster' },
          rasterFeld('Tabelle (OID)', modellFeld(m, 'Tabelle', 'text', { placeholder: '1.3.6.1.2.1.43.11.1.1' })),
          rasterFeld('Spalte Füllstand *', modellFeld(m, 'FuellstandSpalte', 'number', { min: 1, placeholder: '9' })),
          rasterFeld('Spalte Maximum', modellFeld(m, 'MaximumSpalte', 'number', { min: 1, placeholder: '8' }), 'Optional'),
          rasterFeld('Spalte Beschreibung', modellFeld(m, 'BeschreibungSpalte', 'number', { min: 1, placeholder: '6' }), 'Optional, liefert die Farbe'),
          rasterFeld('Spalte Typ', modellFeld(m, 'TypSpalte', 'number', { min: 1, placeholder: '5' }), 'Optional, liefert die Art'),
          rasterFeld('Art', art))));
      });
      if (!vm.length) materialHost.appendChild(H('div', { class: 'leer', text: 'Kein Verbrauchsmaterial per SNMP.' }));
    }

    function zeichneForm(d) {
      orig = JSON.parse(JSON.stringify(d || {}));
      zl = arr(d.Zaehler).map(zaehlerAusDef);
      vm = arr(d.Verbrauchsmaterial).map(materialAusDef);
      var e = d.Erkennung || {}, sn = d.Snmp || {}, ge = d.Geraet || {};
      f = {};
      leeren(wurzel);

      f.name = eingabe('text', d.Name, { maxlength: 100, required: true, placeholder: 'z. B. canon-ir-adv', style: { width: '100%' } });
      f.hersteller = eingabe('text', d.Hersteller, { maxlength: 50, required: true, placeholder: 'z. B. Canon', style: { width: '100%' } });
      f.beschreibung = textbereich(d.Beschreibung, 2);
      wurzel.appendChild(abschnitt('Allgemein', null, H('div', { class: 'raster' },
        rasterFeld('Name *', f.name, 'Wird beim Gerät ausgewählt. Buchstaben, Ziffern, Punkt, Unterstrich, Minus.'),
        rasterFeld('Hersteller *', f.hersteller, 'Wird als Hersteller in der Datenbank gespeichert. Hersteller und Seriennummer kennzeichnen ein Gerät eindeutig.'),
        rasterFeld('Beschreibung', f.beschreibung))));

      f.prefix = textbereich(arr(e.SysObjectIdPrefix).join('\n'), 2, '1.3.6.1.4.1.1602');
      f.regex = eingabe('text', e.SysDescrRegex, { placeholder: '(?i)canon', style: { width: '100%' } });
      f.rueckfall = H('input', { type: 'checkbox' }); f.rueckfall.checked = d.Standard === true;
      wurzel.appendChild(abschnitt('Automatische Erkennung', 'Ohne Erkennung wird das Profil nur verwendet, wenn es beim Gerät ausdrücklich gewählt ist. Die Erkennung prüft sysObjectID (Anfang der OID) und sysDescr (regulärer Ausdruck).', H('div', { class: 'raster' },
        rasterFeld('sysObjectID beginnt mit', f.prefix, 'Eine OID je Zeile. Die Herstellerkennung (Enterprise-Nummer) steht im Handbuch oder in einem SNMP-Walk (1.3.6.1.2.1.1.2.0).'),
        rasterFeld('sysDescr passt auf', f.regex, 'Regulärer Ausdruck. (?i) = Groß-/Kleinschreibung egal.'),
        rasterFeld('Rückfallprofil', H('label', { class: 'zeile' }, f.rueckfall, 'Verwenden, wenn kein anderes Profil passt'), 'Höchstens ein Profil sollte Rückfallprofil sein.'))));

      f.snVersion = auswahl([['', 'Standard'], ['1', 'SNMP v1'], ['2c', 'SNMP v2c']], sn.Version);
      f.snCommunity = eingabe('text', sn.Community, { maxlength: 100, style: { width: '100%' } });
      f.snPort = eingabe('number', sn.Port, { min: 1, max: 65535, placeholder: '161' });
      f.snZeit = eingabe('number', sn.TimeoutMs, { min: 200, max: 60000, placeholder: '2000' });
      f.snWdh = eingabe('number', sn.Wiederholungen, { min: 0, max: 5, placeholder: '1' });
      wurzel.appendChild(abschnitt('SNMP', 'Alle Angaben optional. Eine Community oder Version beim Gerät hat Vorrang vor dem Profil, das Profil vor den Standardwerten.', H('div', { class: 'raster' },
        rasterFeld('Version', f.snVersion), rasterFeld('Community', f.snCommunity), rasterFeld('Port', f.snPort),
        rasterFeld('Zeitlimit je Anfrage (ms)', f.snZeit), rasterFeld('Wiederholungen', f.snWdh))));

      var geraetFelder = H('div', { class: 'raster' });
      [['Seriennummer', 'Pflicht. Mehrere OIDs: der Reihe nach probieren, die erste mit Wert gilt.', '1.3.6.1.2.1.43.5.1.1.17.1'], ['Modell', 'Mehrere OIDs möglich.', '1.3.6.1.2.1.25.3.2.1.3.1'], ['Name', null, '1.3.6.1.2.1.1.5.0'], ['Standort', null, '1.3.6.1.2.1.1.6.0'], ['Produkt', null, null]].forEach(function (x) {
        f['g' + x[0]] = textbereich(arr(ge[x[0]]).join('\n'), 2, x[2] || '');
        geraetFelder.appendChild(rasterFeld(x[0] + ' (OID)', f['g' + x[0]], x[1]));
      });
      wurzel.appendChild(abschnitt('Gerätedaten (OIDs)', 'Eine OID je Zeile.', geraetFelder));

      zeichneZaehler();
      wurzel.appendChild(abschnitt('Zähler (OIDs)', 'Eine Tabelle liefert mehrere Zähler auf einmal (jede Zeile ein Zähler, der Zeilenindex ist die Kennung). Ein Einzelwert ist eine einzelne OID. Die Zuordnung der Zähler zu Kennzahlen (Gesamt, Farbe …) erfolgt unter „Zählerzuordnung“.', H('div', null, zaehlerHost,
        H('div', { class: 'aktionen', style: { marginTop: '8px' } },
          H('button', { class: 'btn', type: 'button', text: 'Tabelle hinzufügen', onclick: function () { zl.push(zaehlerAusDef({ Gruppe: 'haupt' })); zl[zl.length - 1].typ = 'tabelle'; zeichneZaehler(); } }),
          H('button', { class: 'btn', type: 'button', text: 'Einzelwert hinzufügen', onclick: function () { zl.push(zaehlerAusDef({ Gruppe: 'haupt' })); zl[zl.length - 1].typ = 'einzel'; zeichneZaehler(); } })))));

      zeichneMaterial();
      wurzel.appendChild(abschnitt('Verbrauchsmaterial (OIDs)', 'Toner und anderes Verbrauchsmaterial per SNMP (Standard-Printer-MIB: Tabelle 1.3.6.1.2.1.43.11.1.1). Der Füllstand wird als Prozent vom Maximum berechnet.', H('div', null, materialHost,
        H('div', { class: 'aktionen', style: { marginTop: '8px' } }, H('button', { class: 'btn', type: 'button', text: 'Tabelle hinzufügen', onclick: function () { vm.push(materialAusDef({ Tabelle: '1.3.6.1.2.1.43.11.1.1', TypSpalte: 5, BeschreibungSpalte: 6, MaximumSpalte: 8, FuellstandSpalte: 9 })); zeichneMaterial(); } })))));
    }

    // Test mit einem Gerät (ohne zu speichern)
    var tZiel = eingabe('text', '', { placeholder: 'Adresse eines Geräts, z. B. 192.0.2.2', style: { width: '260px' } });
    var tComm = eingabe('text', '', { placeholder: 'Community (optional)', style: { width: '180px' } });
    var tKnopf = H('button', { class: 'btn', type: 'button', text: 'Profil mit Gerät testen', onclick: function () {
      leeren(meld); leeren(testBox);
      if (!tZiel.value.trim()) { meld.appendChild(meldungBox('fehler', 'Bitte die Adresse eines Geräts zum Testen eintragen.')); return; }
      var def;
      try { def = jsonModus ? JSON.stringify(JSON.parse(jsonFeld.value)) : JSON.stringify(baueDef()); } catch (e) { meld.appendChild(meldungBox('fehler', 'Das JSON ist ungültig: ' + e.message)); return; }
      tKnopf.disabled = true;
      testBox.appendChild(H('div', { class: 'muted', text: 'Das Gerät wird mit diesem Profil abgefragt. Das kann bis zu einer Minute dauern ...' }));
      api('/api/abfrage/test', { method: 'POST', body: { ziel: tZiel.value, community: tComm.value, profilDefinition: def } }).then(function (res) { leeren(testBox).appendChild(testErgebnis(res)); })
        .catch(function (e) { leeren(testBox).appendChild(meldungBox('fehler', e.message)); }).then(function () { tKnopf.disabled = false; });
    } });

    var umschalter = H('button', { class: 'btn', type: 'button', text: 'JSON anzeigen', onclick: function () {
      leeren(meld);
      if (!jsonModus) {
        var d1;
        try { d1 = baueDef(); } catch (e) { meld.appendChild(meldungBox('fehler', e.message)); return; }
        jsonFeld = textbereich(JSON.stringify(d1, null, 2), 24);
        jsonFeld.style.fontFamily = 'ui-monospace, Consolas, monospace';
        leeren(wurzel).appendChild(jsonFeld);
        jsonModus = true; umschalter.textContent = 'Formular anzeigen';
      }
      else {
        var d2;
        try { d2 = JSON.parse(jsonFeld.value); } catch (e) { meld.appendChild(meldungBox('fehler', 'Das JSON ist ungültig: ' + e.message)); return; }
        if (!d2 || typeof d2 !== 'object' || Array.isArray(d2)) { meld.appendChild(meldungBox('fehler', 'Ein Profil muss ein JSON-Objekt sein.')); return; }
        jsonModus = false; umschalter.textContent = 'JSON anzeigen';
        zeichneForm(d2);
      }
    } });

    zeichneForm(def);
    var koerper = H('div', null,
      H('div', { class: 'aktionen', style: { marginBottom: '10px' } }, umschalter, H('span', { class: 'muted', text: 'Im JSON lässt sich jede Eigenschaft des Profils bearbeiten, auch solche ohne Formularfeld.' })),
      wurzel, meld,
      H('fieldset', { class: 'abschnitt' }, H('legend', { text: 'Testen' }), H('div', { class: 'aktionen' }, tZiel, tComm, tKnopf), testBox));

    var dlg;
    var knopfSpeichern = H('button', { class: 'btn primary', type: 'button', text: 'Speichern', onclick: function () {
      leeren(meld);
      var text;
      try { text = jsonModus ? JSON.stringify(JSON.parse(jsonFeld.value)) : JSON.stringify(baueDef()); } catch (e) { meld.appendChild(meldungBox('fehler', 'Das JSON ist ungültig: ' + e.message)); return; }
      knopfSpeichern.disabled = true;
      api(neu ? '/api/abfrage/profile' : '/api/abfrage/profile/' + p.id, { method: neu ? 'POST' : 'PUT', body: { definition: text } })
        .then(function () { dlg.close(); fertig(); })
        .catch(function (er) { meld.appendChild(meldungBox('fehler', er.message)); knopfSpeichern.disabled = false; });
    } });
    dlg = dialog(neu ? 'Neues SNMP-Profil' : 'SNMP-Profil bearbeiten', koerper, [H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }), knopfSpeichern]);
    dlg.classList.add('breit');
    if (hinweis) meld.appendChild(meldungBox('fehler', hinweis));
  }

  // ---------- Einstellungen: Druckserver (Erfassung der Druckaufträge aller Benutzer) ----------
  function tabDruckserver(host) {
    return Promise.all([api('/api/einstellungen'), api('/api/druckserver/status')]).then(function (r) {
      var d = r[0], w = d.werte, el = {};
      var statusHost = H('div');
      var abrufMsg = H('div', { style: { marginTop: '10px' } });
      var gestoppt = false;
      var LOGTEXT = {
        aus: 'Das Ereignisprotokoll des Druckdienstes ist in Windows ausgeschaltet. Solange es aus ist, gibt es keine Daten.',
        klein: 'Das Ereignisprotokoll ist eingeschaltet, aber sehr klein. Bei vielen Druckaufträgen überschreibt Windows alte Einträge, bevor der Server sie abgerufen hat.',
        fehlt: 'Dieser Rechner hat kein Ereignisprotokoll des Druckdienstes. Die Erfassung muss auf dem Windows-Druckserver laufen (Rolle „Druck- und Dokumentdienste“).',
        zugriff: 'Das Konto des Servers darf das Ereignisprotokoll nicht lesen. Es muss Mitglied der lokalen Gruppe „Ereignisprotokollleser“ (Event Log Readers) oder lokaler Administrator sein.',
        fehler: 'Das Ereignisprotokoll konnte nicht geprüft werden.'
      };

      function zeichneStatus(s) {
        leeren(statusHost);
        var st = s.status || {}, lg = s.log || {};
        var art = !s.aktiv ? badge('inaktiv', 'Ausgeschaltet') : st.aus ? badge('inaktiv', 'Abgeschaltet') : st.laeuft ? badge('ok', 'Abruf läuft') : (st.letzter && !st.letzter.ok) ? badge('fehler', 'Fehler') : badge('ok', 'Aktiv');
        var letzter = st.letzter ? zeitDe(st.letzter.zeit) + ' (' + st.letzter.dauerS + ' s)' : 'noch keiner';
        var letzterZusatz = st.letzter ? fmt(st.letzter.gelesen) + ' Ereignisse gelesen, ' + fmt(st.letzter.neu) + ' neue Aufträge' : null;
        statusHost.appendChild(H('div', { class: 'grid c4' },
          tile('Erfassung', art, 'Rechner: ' + s.rechner + (s.aktiv && st.naechster && !st.laeuft ? ', nächster Abruf ' + zeitDe(st.naechster) : '')),
          tile('Gespeicherte Aufträge', H('span', { text: fmt(s.auftraege) }), s.erster ? zeitDe(s.erster) + ' bis ' + zeitDe(s.letzter) : 'noch keine'),
          tile('Letzter Abruf', H('span', { style: { fontSize: '18px' }, text: letzter }), letzterZusatz),
          tile('Benutzer', H('span', { text: fmt(s.benutzer) }), fmt(s.benutzerAd) + ' mit Daten aus dem Active Directory')));
        if (s.aktiv && st.grund && st.letzter && !st.letzter.ok) statusHost.appendChild(H('div', { class: 'banner crit' }, H('b', { text: 'Abruf fehlgeschlagen. ' }), st.grund));
        else if (s.aktiv && st.grund && !st.laeuft && !st.letzter) statusHost.appendChild(H('div', { class: 'banner' }, st.grund));
        if (st.adFehler) statusHost.appendChild(H('div', { class: 'banner warn' }, H('b', { text: 'Active Directory: ' }), st.adFehler + (st.adTeilweise ? ' Die betroffenen Benutzer werden beim nächsten Abgleich erneut abgefragt, die Statistik funktioniert trotzdem.' : ' Die Namen der Benutzer bleiben leer, die Statistik funktioniert trotzdem.')));
        if (lg.zustand && lg.zustand !== 'ok') {
          var b = H('div', { class: 'banner ' + (lg.zustand === 'klein' ? 'warn' : 'crit') }, H('b', { text: 'Windows-Protokoll: ' }), LOGTEXT[lg.zustand] || '', lg.zustand === 'fehler' && lg.fehler ? ' ' + lg.fehler : '');
          if (lg.zustand === 'aus' || lg.zustand === 'klein' || lg.zustand === 'zugriff') {
            b.appendChild(H('div', { style: { marginTop: '8px' } }, 'Auf dem Druckserver in einer Administrator-PowerShell im Ordner des Servers ausführen (Windows):'));
            b.appendChild(H('pre', { style: { margin: '6px 0 0', padding: '8px 10px', background: 'var(--wash)', borderRadius: '6px', overflow: 'auto' }, text: 'printstat set-druckserver' }));
          }
          statusHost.appendChild(b);
        }
        else if (lg.zustand === 'ok') {
          statusHost.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', margin: '0 0 14px' }, text: 'Windows-Protokoll ' + lg.name + ': eingeschaltet, höchstens ' + DSC.fmt1(lg.maxMb) + ' MB' + (lg.groesseMb !== null && lg.groesseMb !== undefined ? ', aktuell ' + DSC.fmt1(lg.groesseMb) + ' MB' : '') + (lg.anzahl !== null && lg.anzahl !== undefined ? ', ' + fmt(lg.anzahl) + ' Einträge' : '') + '.' }));
        }
      }
      var bereinigungHost = H('div');
      function zeichneBereinigung(s) {
        leeren(bereinigungHost);
        var b = s.bereinigung || {}, l = b.letzter, sum = b.seitStart || {};
        if (b.nurWindows) { bereinigungHost.appendChild(H('div', { class: 'banner' }, 'Die Bereinigung der Druckwarteschlangen gibt es nur auf einem Windows-Druckserver.')); return; }
        var art = b.aus ? badge('inaktiv', 'Abgeschaltet') : !b.aktiv ? badge('inaktiv', 'Ausgeschaltet') : b.laeuft ? badge('ok', 'Läuft') : (l && !l.ok) ? badge('fehler', 'Fehler') : badge('ok', 'Aktiv');
        var letzterText = l ? zeitDe(l.zeit) + ' (' + fmt(l.dauerMs) + ' ms)' : 'noch keiner';
        var letzterZusatz = l ? fmt(l.gelesen) + ' Aufträge gelesen, ' + fmt(l.entfernt) + ' entfernt' : null;
        var summe = sum.fehler + sum.alter + sum.haengend;
        bereinigungHost.appendChild(H('div', { class: 'grid c3' },
          tile('Bereinigung', art, b.aus ? 'Mit --ohne-druckserver abgeschaltet' : null),
          tile('Letzter Lauf', H('span', { style: { fontSize: '18px' }, text: letzterText }), letzterZusatz),
          tile('Entfernt seit Start', H('span', { text: fmt(summe) }), fmt(sum.fehler) + ' mit Fehler, ' + fmt(sum.alter) + ' zu alt, ' + fmt(sum.haengend) + ' hängend; Spooler ' + fmt(sum.spooler) + '× zurückgesetzt' + (sum.misslungen ? ', ' + fmt(sum.misslungen) + ' nicht entfernbar' : ''))));
        if (b.aktiv && l && !l.ok && l.meldung) bereinigungHost.appendChild(H('div', { class: 'banner crit' }, H('b', { text: 'Letzter Lauf fehlgeschlagen. ' }), l.meldung));
      }
      function aktualisiere() {
        if (gestoppt) return;
        if (!state.route || state.route.path !== '/einstellungen/druckserver' || document.querySelector('dialog[open]')) return;
        api('/api/druckserver/status', { auto: true }).then(function (x) { zeichneStatus(x); zeichneBereinigung(x); }).catch(function () { });
      }
      var timer = setInterval(function () {
        if (!state.route || state.route.path !== '/einstellungen/druckserver' || !document.body.contains(statusHost)) { gestoppt = true; clearInterval(timer); return; }
        aktualisiere();
      }, 5000);
      zeichneStatus(r[1]);
      zeichneBereinigung(r[1]);

      var jetzt = H('button', { class: 'btn', type: 'button', text: 'Jetzt abrufen', onclick: function () {
        jetzt.disabled = true; leeren(abrufMsg);
        api('/api/druckserver/abruf', { method: 'POST', body: {} }).then(function (x) {
          abrufMsg.appendChild(meldungBox('ok', x.meldung || 'Der Abruf wurde angefordert.'));
          setTimeout(aktualisiere, 4000);
        }).catch(function (e) { abrufMsg.appendChild(meldungBox('fehler', e.message)); }).then(function () { jetzt.disabled = false; });
      } });
      host.appendChild(H('div', { class: 'aktionen', style: { marginBottom: '12px' } }, jetzt, H('a', { class: 'btn', href: '#/benutzer', text: 'Benutzerstatistik öffnen' }), H('a', { class: 'btn', href: '#/einstellungen/geraete', text: 'Drucker den Geräten zuordnen' }), H('a', { class: 'btn', href: '#/logs?q=ereignisse', text: 'Live-Protokoll des Druckdienstes' })));
      host.appendChild(abrufMsg);
      host.appendChild(statusHost);

      var form = H('form', { class: 'formular' });
      var an = checkbox(w['druckserver.aktiv'] === '1', 'Druckaufträge aller Benutzer aus dem Windows-Protokoll erfassen');
      el['druckserver.aktiv'] = an.box;
      form.appendChild(feld('Erfassung', an.label, 'Nur auf dem Windows-Druckserver sinnvoll, auf dem die Benutzer drucken. Standardmäßig ausgeschaltet.'));
      el['druckserver.intervall_sekunden'] = eingabe('number', w['druckserver.intervall_sekunden'], { min: 10, max: 3600, style: { width: '110px' } });
      form.appendChild(feld('Abrufintervall (Sekunden)', el['druckserver.intervall_sekunden'], 'So oft liest der Server neue Ereignisse. Neue Aufträge erscheinen in der Statistik nach spätestens diesem Abstand.'));
      el['druckserver.aufbewahrung_tage'] = eingabe('number', w['druckserver.aufbewahrung_tage'], { min: 0, max: 3650, style: { width: '110px' } });
      form.appendChild(feld('Aufträge aufbewahren (Tage)', el['druckserver.aufbewahrung_tage'], 'Ältere Aufträge werden täglich gelöscht. 0 = nie löschen. Wählen Sie nur so lange, wie die Auswertung es braucht.'));
      var dok = checkbox(w['druckserver.dokumentnamen'] === '1', 'Dokumentnamen speichern');
      el['druckserver.dokumentnamen'] = dok.box;
      form.appendChild(feld('Dokumentnamen', dok.label, 'Standard: aus. Dokumentnamen können Inhalte verraten. Windows liefert sie nur, wenn die Gruppenrichtlinie „Allow job name in event logs“ (Computerkonfiguration > Administrative Vorlagen > Drucker) eingeschaltet ist. Bereits gespeicherte Namen bleiben bis zum Ablauf der Aufbewahrung erhalten.'));
      var ad = checkbox(w['druckserver.ad_abgleich'] === '1', 'Name, Abteilung, E-Mail und Organisationseinheit aus dem Active Directory holen');
      el['druckserver.ad_abgleich'] = ad.box;
      form.appendChild(feld('Active Directory', ad.label, 'Nutzt die Domäne aus Einstellungen > Anmeldung und das Konto des Servers. Ohne Abgleich erscheinen nur die Kontonamen. Gelesen werden nur die genannten Felder.'));
      el['druckserver.ad_tage'] = eingabe('number', w['druckserver.ad_tage'], { min: 1, max: 365, style: { width: '110px' } });
      form.appendChild(feld('AD-Daten erneuern nach (Tage)', el['druckserver.ad_tage'], 'So alt dürfen die gespeicherten Angaben eines Benutzers werden, bevor sie neu aus dem Active Directory gelesen werden.'));
      el['druckserver.ausschluss'] = textbereich(w['druckserver.ausschluss'], 4, 'svc-*\nadministrator');
      form.appendChild(feld('Konten ausschließen', el['druckserver.ausschluss'], 'Ein Konto je Zeile, * und ? als Platzhalter (z. B. svc-*). Diese Konten werden nicht erfasst. Gedacht für Dienst- und Testkonten.'));

      var msg = H('div');
      var speichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      form.appendChild(H('div', { class: 'aktionen' }, speichern, msg));
      form.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(el).forEach(function (k) { werte[k] = el[k].type === 'checkbox' ? (el[k].checked ? '1' : '0') : el[k].value; });
        speichern.disabled = true;
        speichereEinstellungen({ werte: werte }).then(function () {
          leeren(msg).appendChild(meldungBox('ok', 'Gespeichert. Die Erfassung übernimmt die Werte beim nächsten Abruf.'));
          setTimeout(function () { if (state.route && state.route.path === '/einstellungen/druckserver') render(); }, 900);
        }).catch(function (er) { leeren(msg).appendChild(meldungBox('fehler', er.message)); }).then(function () { speichern.disabled = false; });
      });
      host.appendChild(H('div', { style: { marginTop: '16px' } }, card('Einstellungen der Erfassung', 'Gilt für den Server auf diesem Rechner.', form)));

      var bel = {};
      var bform = H('form', { class: 'formular' });
      var ban = checkbox(w['druckbereinigung.aktiv'] === '1', 'Warteschlangen der Drucker regelmäßig bereinigen');
      bel['druckbereinigung.aktiv'] = ban.box;
      bform.appendChild(feld('Bereinigung', ban.label, 'Entfernt Aufträge, die eine Warteschlange blockieren oder nicht mehr gebraucht werden. Entfernte Aufträge werden nicht gedruckt und sind nicht wiederherzustellen. Standardmäßig ausgeschaltet. Der Server muss dafür mit den Rechten eines lokalen Administrators oder als SYSTEM laufen.'));
      bel['druckbereinigung.intervall_sekunden'] = eingabe('number', w['druckbereinigung.intervall_sekunden'], { min: 10, max: 3600, style: { width: '110px' } });
      bform.appendChild(feld('Prüfintervall (Sekunden)', bel['druckbereinigung.intervall_sekunden'], 'So oft werden die Warteschlangen aller Drucker dieses Servers geprüft.'));
      bel['druckbereinigung.fehler_sekunden'] = eingabe('number', w['druckbereinigung.fehler_sekunden'], { min: 0, max: 86400, style: { width: '110px' } });
      bform.appendChild(feld('Aufträge mit Fehler entfernen nach (Sekunden)', bel['druckbereinigung.fehler_sekunden'], 'Ein Auftrag mit dem Status „Error“ hält die Warteschlange an. Er wird entfernt, sobald er so lange in der Warteschlange steht. 0 = aus, sonst mindestens 5.'));
      bel['druckbereinigung.alter_sekunden'] = eingabe('number', w['druckbereinigung.alter_sekunden'], { min: 0, max: 2592000, style: { width: '110px' } });
      bform.appendChild(feld('Aufträge entfernen nach (Sekunden)', bel['druckbereinigung.alter_sekunden'], 'Aufträge, die so lange in der Warteschlange stehen, druckt niemand mehr. 3600 = 1 Stunde. 0 = aus, sonst mindestens 60.'));
      bel['druckbereinigung.haengend_sekunden'] = eingabe('number', w['druckbereinigung.haengend_sekunden'], { min: 0, max: 2592000, style: { width: '110px' } });
      bform.appendChild(feld('Spooler zurücksetzen nach (Sekunden)', bel['druckbereinigung.haengend_sekunden'], 'Steht ein Auftrag trotzdem so lange da (etwa im Status „Deleting“), hält der Server den Dienst „Druckwarteschlange“ kurz an, löscht die Spooldateien dieser Aufträge und alte temporäre Dateien und startet den Dienst wieder. Dabei kann etwa eine halbe Minute lang niemand drucken; das geschieht höchstens alle 10 Minuten. 7200 = 2 Stunden. 0 = aus, sonst mindestens 600.'));
      var bmsg = H('div');
      var bspeichern = H('button', { class: 'btn primary', type: 'submit', text: 'Speichern' });
      bform.appendChild(H('div', { class: 'aktionen' }, bspeichern, H('a', { class: 'btn', href: '#/logs?q=Druckbereinigung', text: 'Protokoll der Bereinigung' }), bmsg));
      bform.addEventListener('submit', function (e) {
        e.preventDefault();
        var werte = {};
        Object.keys(bel).forEach(function (k) { werte[k] = bel[k].type === 'checkbox' ? (bel[k].checked ? '1' : '0') : bel[k].value; });
        bspeichern.disabled = true;
        speichereEinstellungen({ werte: werte }).then(function () {
          leeren(bmsg).appendChild(meldungBox('ok', 'Gespeichert. Die Bereinigung übernimmt die Werte beim nächsten Lauf.'));
          setTimeout(function () { if (state.route && state.route.path === '/einstellungen/druckserver') render(); }, 900);
        }).catch(function (er) { leeren(bmsg).appendChild(meldungBox('fehler', er.message)); }).then(function () { bspeichern.disabled = false; });
      });
      host.appendChild(H('div', { style: { marginTop: '16px' } }, card('Bereinigung der Druckwarteschlangen', 'Läuft auf dem Windows-Druckserver. Jeder entfernte Auftrag steht mit Grund, Nummer, Drucker, Benutzer und Zeit im Protokoll.', H('div', null, bereinigungHost, bform))));

      host.appendChild(H('div', { class: 'grid', style: { marginTop: '16px' } }, card('Datenschutz', null, H('div', null,
        H('p', { style: { marginTop: 0 }, text: 'Die Erfassung speichert, wer wann auf welchem Drucker wie viele Seiten gedruckt hat. Das sind personenbezogene Daten. Klären Sie den Einsatz vorher mit dem Datenschutz und, wenn vorhanden, mit der Personalvertretung, und informieren Sie die Benutzer.' }),
        H('ul', { class: 'liste' },
          H('li', { text: 'Die Seiten „Benutzer“ und „Logs“ sind nur für Administratoren sichtbar.' }),
          H('li', { text: 'Dokumentnamen werden nur gespeichert, wenn Sie das einschalten.' }),
          H('li', { text: 'Aufträge werden nach der eingestellten Aufbewahrungszeit gelöscht, die Daten eines Benutzers lassen sich jederzeit auf seiner Detailseite löschen.' }),
          H('li', { text: 'Der CSV-Export und die Berichte enthalten keine E-Mail-Adressen.' }))))));
    });
  }

  // ---------- Seiten: Benutzer (Druckaufträge je AD-Konto, nur Administratoren) ----------
  function bytesText(n) {
    n = Number(n) || 0;
    if (n < 1024) return n + ' B';
    if (n < 1048576) return DSC.fmt1(n / 1024) + ' KB';
    if (n < 1073741824) return DSC.fmt1(n / 1048576) + ' MB';
    return DSC.fmt1(n / 1073741824) + ' GB';
  }
  // Zeitraum und Filter der Benutzerseiten als Query-String. extra: Wert setzt, '' entfernt den Parameter
  function benutzerQs(extra) {
    var p = new URLSearchParams(), f = state.filter, q = state.route.qs;
    p.set('von', f.von); p.set('bis', f.bis);
    ['drucker', 'gruppe'].forEach(function (k) { if (q.get(k)) p.set(k, q.get(k)); });
    if (extra) Object.keys(extra).forEach(function (k) { if (extra[k]) p.set(k, extra[k]); else p.delete(k); });
    return p.toString();
  }
  function benutzerLink(pfad, extra) { return '#' + pfad + '?' + benutzerQs(extra); }
  function benutzerName(x) { return x.name ? x.name : x.benutzer; }
  function benutzerNav(aktiv) {
    var nav = H('nav', { class: 'unternav', 'aria-label': 'Benutzerstatistik' });
    [['/benutzer', 'Übersicht'], ['/benutzer/liste', 'Benutzerliste']].forEach(function (t) {
      nav.appendChild(H('a', { href: benutzerLink(t[0], { benutzer: '' }), text: t[1], 'aria-current': t[0] === aktiv ? 'page' : null }));
    });
    return nav;
  }
  function datenschutzHinweis() {
    return H('div', { class: 'muted', style: { fontSize: '12px', margin: '4px 0 14px' }, text: 'Personenbezogene Daten: Diese Seiten sind nur für Administratoren sichtbar. Die Auswertung zeigt Seiten und Aufträge je Konto, bei Bedarf mit dem Namen aus dem Active Directory.' });
  }
  // Hinweis zum Zustand der Erfassung (null = alles in Ordnung)
  function erfassungBanner(e) {
    if (!e) return null;
    var s = e.status || {};
    var ziel = H('a', { href: '#/einstellungen/druckserver', text: 'Einstellungen > Druckserver' });
    if (!e.aktiv) return H('div', { class: 'banner warn' }, H('b', { text: 'Die Erfassung ist ausgeschaltet. ' }), 'Es werden keine neuen Druckaufträge gespeichert. Einschalten unter ', ziel, '.');
    if (s.aus) return H('div', { class: 'banner warn' }, s.grund || 'Die Erfassung ist in diesem Server abgeschaltet.');
    if (s.letzter && !s.letzter.ok) return H('div', { class: 'banner crit' }, H('b', { text: 'Der letzte Abruf des Druckprotokolls ist fehlgeschlagen. ' }), (s.letzter.meldung || s.grund || '') + ' Mehr dazu unter ', ziel, '.');
    if (!e.auftraege) return H('div', { class: 'banner' }, H('b', { text: 'Noch keine Druckaufträge gespeichert. ' }), 'Die Erfassung ist eingeschaltet. Ist das Protokoll des Druckdienstes in Windows eingeschaltet? Das zeigt ', ziel, '.');
    return null;
  }
  // Standortnummer -> Name des Standorts (Einstellungen > Standorte). Die Gruppe der Benutzer ist meist die Standortnummer aus dem
  // Active Directory; angezeigt wird der Name des Standorts. Nur für Administratoren (wie die ganze Benutzerauswertung),
  // 60 Sekunden gemerkt. Schlägt das Laden fehl, bleiben die Nummern stehen.
  function ladeStandortNamen() {
    var c = state.standortNamen;
    if (c && Date.now() - c.zeit < 60000) return Promise.resolve(c.map);
    return api('/api/standorte').then(function (r) {
      var map = {};
      arr(r && r.standorte).forEach(function (x) { map[x.nummer] = x.name; });
      state.standortNamen = { zeit: Date.now(), map: map };
      return map;
    }).catch(function (e) {
      if (e.anmeldung) throw e;
      return c ? c.map : {};
    });
  }
  function standortText(wert) {
    var w = String(wert === null || wert === undefined ? '' : wert);
    var map = state.standortNamen && state.standortNamen.map;
    return map && /^\d{6}$/.test(w) && map[w] ? map[w] : w;
  }
  // Auswahl für Drucker und Standort (Gruppe); Änderungen laden die Seite neu
  function benutzerFilterZeile(filter) {
    var q = state.route.qs;
    var zeile = H('div', { class: 'filter', style: { margin: '0 0 14px' } });
    function auswahlFeld(titel, alle, werte, key, text) {
      var sel = H('select', { 'aria-label': titel });
      sel.appendChild(H('option', { value: '', text: alle }));
      var cur = q.get(key) || '';
      var liste = (werte || []).slice();
      if (cur && liste.indexOf(cur) < 0) liste.push(cur);
      var eintraege = liste.map(function (n) { return { wert: n, text: text ? text(n) : n }; });
      if (text) {
        // Standorte mit Namen zuerst (nach Namen sortiert), dann alles andere, „(unbekannt)“ zuletzt;
        // tragen zwei Einträge denselben Namen, hilft die Nummer beim Unterscheiden
        var rang = function (e) { return e.wert === '(unbekannt)' ? 2 : (e.text !== e.wert ? 0 : 1); };
        eintraege.sort(function (a, b) { return rang(a) - rang(b) || a.text.localeCompare(b.text, 'de', { numeric: true, sensitivity: 'base' }); });
        var zahl = {};
        eintraege.forEach(function (e) { zahl[e.text] = (zahl[e.text] || 0) + 1; });
        eintraege.forEach(function (e) { if (zahl[e.text] > 1 && e.text !== e.wert) e.text = e.text + ' (' + e.wert + ')'; });
      }
      eintraege.forEach(function (e) { sel.appendChild(H('option', { value: e.wert, text: e.text })); });
      sel.value = cur;
      sel.addEventListener('change', function () { var ex = {}; ex[key] = sel.value; location.hash = benutzerLink(state.route.path, ex); });
      return sel;
    }
    zeile.appendChild(auswahlFeld('Drucker', 'Alle Drucker', filter.drucker, 'drucker'));
    zeile.appendChild(auswahlFeld('Standort', 'Alle Standorte', filter.gruppen, 'gruppe', standortText));
    if (q.get('drucker') || q.get('gruppe')) zeile.appendChild(H('button', { class: 'btn klein', type: 'button', text: 'Filter zurücksetzen', onclick: function () { location.hash = benutzerLink(state.route.path, { drucker: '', gruppe: '' }); } }));
    return zeile;
  }
  // Seiten je Uhrzeit immer als Liste mit 24 Zahlen (0 bis 23 Uhr), auch wenn die Antwort null, ein Einzelwert oder ein Objekt mit value ist
  function stundenListe(x) {
    var l = (x && !Array.isArray(x) && Array.isArray(x.value)) ? x.value : arr(x);
    var out = [];
    for (var i = 0; i < 24; i++) out.push(Number(l[i]) || 0);
    return out;
  }
  function stundenChart(stunden, titel) {
    return DSC.zeitChart({ titel: titel, labels: stunden.map(function (x, i) { return String(i); }), series: [{ name: 'Seiten', color: 'var(--s3)', values: stunden }], kind: 'saeulen', xTick: function (k) { return k; }, xTitle: function (k) { return k + ' Uhr'; }, wertMax: true, hoehe: 200, vorName: 'vorherige Stunde' });
  }
  function benutzerVerlaufKarte(v, z, titel) {
    var lab = DSC.keyLabels(v.raster);
    var einheit = v.raster === 'monat' ? 'Monat' : v.raster === 'woche' ? 'Woche' : 'Tag';
    return chartKarte({
      titel: titel + ' pro ' + einheit, sub: zeitraumText(z),
      modi: [{ k: 'seiten', t: 'Seiten' }, { k: 'auftraege', t: 'Aufträge' }],
      build: function (modus) {
        var vals = modus === 'auftraege' ? v.auftraege : v.seiten;
        return DSC.zeitChart({ titel: titel, labels: v.schluessel, series: [{ name: modus === 'auftraege' ? 'Aufträge' : 'Seiten', color: 'var(--s3)', values: vals }], kind: 'saeulen', xTick: lab.tick, xTitle: lab.title, wertMax: true, vorName: vorWort(v.raster), aktionen: zeitAktionen(v.schluessel, v.raster, z) });
      },
      tabelle: function () { return { kopf: [einheit, 'Seiten', 'Aufträge'], zeilen: v.schluessel.map(function (k, i) { return [lab.title(k), fmt(v.seiten[i]), fmt(v.auftraege[i])]; }) }; }
    });
  }

  // Listenfelder der Antwort sicher als Liste behandeln (Absicherung gegen Einzelobjekt oder null)
  function listenFelder(d, namen) {
    namen.forEach(function (n) { d[n] = arr(d[n]); });
    if (d.filter) { d.filter.drucker = arr(d.filter.drucker); d.filter.gruppen = arr(d.filter.gruppen); }
    return d;
  }

  function viewBenutzer(d) {
    listenFelder(d, ['topBenutzer', 'topDrucker', 'gruppen', 'clients', 'wochentage']);
    d.stunden = stundenListe(d.stunden);
    var root = H('div');
    var z = d.zeitraum, k = d.kpi, kv = d.kpiVorher;
    root.appendChild(benutzerNav('/benutzer'));
    var bn = erfassungBanner(d.erfassung);
    if (bn) root.appendChild(bn);
    root.appendChild(datenschutzHinweis());
    root.appendChild(benutzerFilterZeile(d.filter));

    var schnitt = k.benutzer > 0 ? k.seiten / k.benutzer : 0;
    var hero = H('section', { class: 'card tile heldin' }, H('div', { class: 'label', text: 'Gedruckte Seiten (Benutzer)' }), H('div', { class: 'wert', text: fmt(k.seiten) }),
      H('div', { class: 'zusatz' }, zeitraumText(z), kv.seiten ? [H('br'), delta(k.seiten, kv.seiten)] : null));
    var tAuftraege = tile('Druckaufträge', H('span', { text: fmt(k.auftraege) }), kv.auftraege ? delta(k.auftraege, kv.auftraege) : (k.ohneSeiten ? fmt(k.ohneSeiten) + ' ohne Seitenzahl' : null));
    var tBenutzer = tile('Aktive Benutzer', H('span', { text: fmt(k.benutzer) }), 'Ø ' + fmt(Math.round(schnitt)) + ' Seiten je Benutzer');
    var tDaten = tile('Datenmenge', H('span', { text: bytesText(k.bytes) }), k.ohneSeiten ? fmt(k.ohneSeiten) + ' Aufträge ohne Seitenzahl' : 'Größe der Druckaufträge');
    root.appendChild(H('div', { class: 'grid hero' }, hero, tAuftraege, tBenutzer, tDaten));

    if (!k.auftraege) {
      root.appendChild(H('div', { class: 'grid' }, card('Keine Druckaufträge', zeitraumText(z), H('div', { class: 'leer', text: 'Im gewählten Zeitraum (mit den gewählten Filtern) sind keine Druckaufträge gespeichert.' }))));
      return root;
    }
    root.appendChild(H('div', { class: 'grid' }, benutzerVerlaufKarte(d.verlauf, z, 'Seiten')));

    var csv = H('a', { class: 'btn klein', href: '/api/benutzer/export.csv?' + benutzerQs(), text: 'CSV-Export' });
    var c1 = H('div', { class: 'grid c2' });
    c1.appendChild(card('Benutzer mit den meisten Seiten', 'Top 10 im Zeitraum',
      DSC.balken({ farbe: 'var(--s3)', einheit: 'Seiten', zeilen: d.topBenutzer.map(function (x) {
        return { name: benutzerName(x), sub: (x.name ? x.benutzer : '') + (x.gruppe && x.gruppe !== '(unbekannt)' ? (x.name ? ' - ' : '') + standortText(x.gruppe) : ''), wert: x.seiten, href: benutzerLink('/benutzer/detail', { benutzer: x.benutzer, drucker: '', gruppe: '' }) };
      }) }), csv));
    c1.appendChild(card('Standorte', 'Standort laut Active Directory (Abteilung, sonst Organisationseinheit)',
      DSC.balken({ farbe: 'var(--s3)', einheit: 'Seiten', zeilen: d.gruppen.map(function (x) {
        return { name: standortText(x.name), sub: fmt(x.benutzer) + ' Benutzer, ' + DSC.fmt1(x.anteil) + ' %', wert: x.seiten, href: benutzerLink('/benutzer', { gruppe: x.name }) };
      }) })));
    root.appendChild(c1);

    var c2 = H('div', { class: 'grid c2' });
    c2.appendChild(card('Drucker', 'Seiten je Drucker auf dem Druckserver',
      DSC.balken({ farbe: 'var(--s1)', einheit: 'Seiten', zeilen: d.topDrucker.map(function (x) {
        return { name: x.name, sub: fmt(x.benutzer) + ' Benutzer', wert: x.seiten, href: benutzerLink('/benutzer', { drucker: x.name }) };
      }) })));
    c2.appendChild(card('Arbeitsplätze', 'Rechner, von denen am meisten gedruckt wurde',
      DSC.balken({ farbe: 'var(--s7)', einheit: 'Seiten', leer: 'Der Druckdienst meldet keinen Rechnernamen.', zeilen: d.clients.map(function (x) {
        return { name: x.name, sub: fmt(x.benutzer) + ' Benutzer', wert: x.seiten };
      }) })));
    root.appendChild(c2);

    var c3 = H('div', { class: 'grid c2' });
    c3.appendChild(chartKarte({
      titel: 'Seiten nach Uhrzeit', sub: 'Summe über den Zeitraum (Zeit des Servers)',
      build: function () { return stundenChart(d.stunden, 'Uhrzeit'); },
      tabelle: function () { return { kopf: ['Uhrzeit', 'Seiten'], zeilen: d.stunden.map(function (w, i) { return [i + ' Uhr', fmt(w)]; }) }; }
    }));
    c3.appendChild(chartKarte({
      titel: 'Seiten nach Wochentag', sub: 'Summe über den Zeitraum',
      build: function () { return DSC.zeitChart({ titel: 'Wochentage', labels: d.wochentage.map(function (x) { return x.name; }), series: [{ name: 'Seiten', color: 'var(--s3)', values: d.wochentage.map(function (x) { return x.wert; }) }], kind: 'saeulen', xTick: function (x) { return x; }, xTitle: function (x) { return x; }, wertMax: true, hoehe: 200, vorName: 'Vortag' }); },
      tabelle: function () { return { kopf: ['Wochentag', 'Seiten'], zeilen: d.wochentage.map(function (x) { return [x.name, fmt(x.wert)]; }) }; }
    }));
    root.appendChild(c3);
    root.appendChild(H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'Seiten sind die vom Druckdienst gemeldeten Seiten einschließlich Kopien. Ob farbig oder schwarzweiß gedruckt wurde, meldet der Druckdienst nicht. Bei manchen Aufträgen (Aufbereitung auf dem Arbeitsplatz) steht 0 Seiten, dann zählt nur der Auftrag.' }));
    return root;
  }

  function viewBenutzerListe(d) {
    listenFelder(d, ['benutzer']);
    var root = H('div');
    var z = d.zeitraum, k = d.kpi;
    root.appendChild(benutzerNav('/benutzer/liste'));
    var bn = erfassungBanner(d.erfassung);
    if (bn) root.appendChild(bn);
    root.appendChild(datenschutzHinweis());
    root.appendChild(benutzerFilterZeile(d.filter));
    var cols = [
      { k: 'benutzer', t: 'Benutzer', v: function (x) { return benutzerName(x) + ' ' + x.benutzer; }, r: function (x) {
        return H('div', null, H('a', { href: benutzerLink('/benutzer/detail', { benutzer: x.benutzer, drucker: '', gruppe: '' }), text: benutzerName(x) }), x.name ? H('div', { class: 'muted', style: { fontSize: '12px' }, text: x.benutzer }) : null);
      } },
      // Die Gruppe ist meist die Standortnummer: angezeigt wird der Name des Standorts, gesucht und sortiert nach Name und Nummer
      { k: 'gruppe', t: 'Standort', v: function (x) { var t = standortText(x.gruppe); return t === x.gruppe ? t : t + ' ' + x.gruppe; }, r: function (x) { return standortText(x.gruppe); } },
      { k: 'seiten', t: 'Seiten', num: true, suche: false, v: function (x) { return x.seiten; }, r: function (x) { return fmt(x.seiten); } },
      { k: 'anteil', t: 'Anteil', num: true, suche: false, v: function (x) { return x.anteil; }, r: function (x) { return DSC.fmt1(x.anteil) + ' %'; } },
      { k: 'auftraege', t: 'Aufträge', num: true, suche: false, v: function (x) { return x.auftraege; }, r: function (x) { return fmt(x.auftraege); } },
      { k: 'drucker', t: 'Drucker', num: true, suche: false, v: function (x) { return x.drucker; }, r: function (x) { return fmt(x.drucker); } },
      { k: 'letzter', t: 'Letzter Auftrag', suche: false, v: function (x) { return x.letzter; }, r: function (x) { return zeitDe(x.letzter); } },
      { k: 'ad', t: 'Konto im AD', suche: false, v: function (x) { return x.adStatus; }, r: function (x) { return x.adStatus === 'deaktiviert' ? badge('inaktiv', 'Deaktiviert') : x.adStatus === 'nicht gefunden' ? badge('warnung', 'Nicht gefunden') : x.adStatus === 'ok' ? badge('ok', 'Aktiv') : H('span', { class: 'muted', text: 'nicht abgeglichen' }); } }
    ];
    var csv = H('a', { class: 'btn klein', href: '/api/benutzer/export.csv?' + benutzerQs(), text: 'CSV-Export' });
    var sub = zeitraumText(z) + ' - ' + fmt(k.benutzer) + ' Benutzer, ' + fmt(k.seiten) + ' Seiten';
    var tab = tabelle(cols, d.benutzer, { sort: { k: 'seiten', dir: 'desc' }, suche: 'Name, Konto oder Standort suchen', leer: 'Keine Benutzer mit Druckaufträgen im Zeitraum.', max: 100 });
    root.appendChild(card('Benutzer', sub, tab, csv));
    if (d.gekuerzt) root.appendChild(H('div', { class: 'muted', style: { fontSize: '12px' }, text: 'Es werden die 2000 Benutzer mit den meisten Seiten angezeigt. Der CSV-Export enthält bis zu 20000 Benutzer.' }));
    return root;
  }

  function viewBenutzerDetail(d) {
    listenFelder(d, ['drucker', 'clients', 'wochentage', 'letzteAuftraege']);
    d.stunden = stundenListe(d.stunden);
    var root = H('div');
    var p = d.profil, z = d.zeitraum, k = d.kpi, kv = d.kpiVorher;
    root.appendChild(H('div', { style: { margin: '2px 0 14px' } },
      H('a', { href: benutzerLink('/benutzer/liste', { benutzer: '', drucker: '', gruppe: '' }), text: '‹ Benutzerliste' }),
      H('div', { style: { display: 'flex', gap: '12px', alignItems: 'center', flexWrap: 'wrap', marginTop: '6px' } },
        H('h1', { text: p.name || p.benutzer, style: { fontSize: '22px' } }),
        p.adStatus === 'deaktiviert' ? badge('inaktiv', 'Konto deaktiviert') : p.adStatus === 'nicht gefunden' ? badge('warnung', 'Im AD nicht gefunden') : null),
      H('div', { class: 'ink2' }, [p.name ? 'Konto ' + p.benutzer : '', p.titel, p.abteilung].filter(Boolean).join(' - ')),
      p.ou ? H('div', { class: 'muted', text: 'Organisationseinheit: ' + p.ou }) : null,
      p.email ? H('div', { class: 'muted', text: 'E-Mail: ' + p.email }) : null,
      p.aktualisiert ? H('div', { class: 'muted', text: 'Daten aus dem Active Directory vom ' + zeitDe(p.aktualisiert) }) : H('div', { class: 'muted', text: 'Noch nicht mit dem Active Directory abgeglichen.' })));

    var hero = H('section', { class: 'card tile heldin' }, H('div', { class: 'label', text: 'Gedruckte Seiten' }), H('div', { class: 'wert', text: fmt(k.seiten) }),
      H('div', { class: 'zusatz' }, zeitraumText(z), kv.seiten ? [H('br'), delta(k.seiten, kv.seiten)] : null));
    var proAuftrag = k.auftraege > 0 ? k.seiten / k.auftraege : 0;
    root.appendChild(H('div', { class: 'grid hero' }, hero,
      tile('Druckaufträge', H('span', { text: fmt(k.auftraege) }), kv.auftraege ? delta(k.auftraege, kv.auftraege) : null),
      tile('Seiten je Auftrag', H('span', { text: DSC.fmt1(proAuftrag) }), 'Durchschnitt im Zeitraum'),
      tile('Letzter Auftrag', H('span', { style: { fontSize: '20px' }, text: k.letzter ? zeitDe(k.letzter) : '-' }), 'Erster im Zeitraum: ' + (k.erster ? zeitDe(k.erster) : '-'))));

    if (!k.auftraege) {
      root.appendChild(H('div', { class: 'grid' }, card('Keine Druckaufträge', zeitraumText(z), H('div', { class: 'leer', text: 'Der Benutzer hat im gewählten Zeitraum nichts gedruckt. Insgesamt gespeichert: ' + fmt(d.gesamtAuftraege) + ' Aufträge.' }))));
    }
    else {
      root.appendChild(H('div', { class: 'grid' }, benutzerVerlaufKarte(d.verlauf, z, 'Seiten')));
      var c2 = H('div', { class: 'grid c2' });
      c2.appendChild(card('Drucker', 'Seiten je Drucker',
        DSC.balken({ farbe: 'var(--s1)', einheit: 'Seiten', zeilen: d.drucker.map(function (x) { return { name: x.name, sub: fmt(x.auftraege) + ' Aufträge', wert: x.seiten }; }) })));
      c2.appendChild(card('Arbeitsplätze', 'Rechner, von denen gedruckt wurde',
        DSC.balken({ farbe: 'var(--s7)', einheit: 'Seiten', leer: 'Der Druckdienst meldet keinen Rechnernamen.', zeilen: d.clients.map(function (x) { return { name: x.name, sub: fmt(x.auftraege) + ' Aufträge', wert: x.seiten }; }) })));
      root.appendChild(c2);
      root.appendChild(H('div', { class: 'grid' }, chartKarte({
        titel: 'Seiten nach Uhrzeit', sub: 'Summe über den Zeitraum (Zeit des Servers)',
        build: function () { return stundenChart(d.stunden, 'Uhrzeit'); },
        tabelle: function () { return { kopf: ['Uhrzeit', 'Seiten'], zeilen: d.stunden.map(function (w, i) { return [i + ' Uhr', fmt(w)]; }) }; }
      })));
      var cols = [
        { k: 'zeit', t: 'Zeit', suche: false, v: function (x) { return x.zeit; }, r: function (x) { return zeitDe(x.zeit); } },
        { k: 'drucker', t: 'Drucker', v: function (x) { return x.drucker; } },
        { k: 'client', t: 'Arbeitsplatz', v: function (x) { return x.client; } },
        { k: 'seiten', t: 'Seiten', num: true, suche: false, v: function (x) { return x.seiten; }, r: function (x) { return fmt(x.seiten); } },
        { k: 'bytes', t: 'Größe', num: true, suche: false, v: function (x) { return x.bytes; }, r: function (x) { return bytesText(x.bytes); } }
      ];
      if (d.dokumentnamen) cols.push({ k: 'dokument', t: 'Dokument', v: function (x) { return x.dokument; } });
      var sub = k.auftraege > d.letzteAuftraege.length ? 'Die letzten ' + d.letzteAuftraege.length + ' von ' + fmt(k.auftraege) + ' Aufträgen im Zeitraum' : fmt(k.auftraege) + ' Aufträge im Zeitraum';
      root.appendChild(H('div', { class: 'grid' }, card('Letzte Druckaufträge', sub, tabelle(cols, d.letzteAuftraege, { sort: { k: 'zeit', dir: 'desc' }, max: 50, leer: 'Keine Aufträge.' }))));
      if (!d.dokumentnamen) root.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', marginBottom: '14px' }, text: 'Dokumentnamen werden nicht gespeichert (Einstellungen > Druckserver).' }));
    }

    // Daten löschen (Datenschutz)
    var loeschen = H('button', { class: 'btn gefahr', type: 'button', text: 'Druckdaten dieses Benutzers löschen …', onclick: function () { loeschDialog(p); } });
    root.appendChild(H('div', { class: 'grid' }, card('Daten löschen', 'Entfernt alle gespeicherten Druckaufträge dieses Kontos aus der Datenbank.', H('div', null,
      H('p', { class: 'muted', style: { marginTop: 0 }, text: 'Die Ereignisse im Windows-Protokoll des Druckservers bleiben bestehen. Damit das Konto künftig nicht mehr erfasst wird, lässt es sich in die Ausschlussliste eintragen.' }), loeschen))));
    return root;
  }

  function loeschDialog(p) {
    var ausschluss = checkbox(false, 'Konto künftig nicht mehr erfassen (in die Ausschlussliste eintragen)');
    var meld = H('div');
    var dlg;
    var ok = H('button', { class: 'btn gefahr', type: 'button', text: 'Endgültig löschen', onclick: function () {
      ok.disabled = true; leeren(meld);
      api('/api/benutzer/loeschen', { method: 'POST', body: { benutzer: p.benutzer, ausschliessen: ausschluss.box.checked } }).then(function (r) {
        dlg.close();
        location.hash = benutzerLink('/benutzer/liste', { benutzer: '', drucker: '', gruppe: '' });
        return r;
      }).catch(function (e) { meld.appendChild(meldungBox('fehler', e.message)); ok.disabled = false; });
    } });
    var koerper = H('div', null,
      H('p', { style: { marginTop: 0 }, text: 'Alle gespeicherten Druckaufträge von ' + (p.name ? p.name + ' (' + p.benutzer + ')' : p.benutzer) + ' werden gelöscht. Das lässt sich nicht rückgängig machen.' }),
      ausschluss.label, meld);
    dlg = dialog('Druckdaten löschen', koerper, [H('button', { class: 'btn', type: 'button', text: 'Abbrechen', onclick: function () { dlg.close(); } }), ok]);
  }

  // ---------- Seite: Logs (live) ----------
  var logTimer = null, logToken = 0;
  function logStopp() { logToken++; if (logTimer) { clearTimeout(logTimer); logTimer = null; } }

  function uhrzeitKurz(s) { var m = /T(\d{2}:\d{2}:\d{2})/.exec(s || ''); return m ? m[1] : (s || ''); }
  function datumUhrzeit(s) { var m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}:\d{2}:\d{2})/.exec(s || ''); return m ? m[3] + '.' + m[2] + '. ' + m[4] : (s || ''); }

  // Gemeinsame Anzeige: Werkzeugleiste, Zeilenbereich, Abruf in festem Abstand.
  // opt: werkzeug[] (Knoten), url(marke), verarbeite(d) -> { marke, zuruecksetzen, zeilen: [{ el, text, stufe }], archiv, hinweis }, leerText, stufeFilter (true = Auswahl im Browser)
  function logAnsicht(opt) {
    var token = logToken;
    var s = { live: true, folgen: true, marke: null, takt: 3000, anzahl: 0, archiv: false, geladen: false };
    var pane = H('div', { class: 'logpane', role: 'log', 'aria-live': 'off', tabindex: '0' });
    var meld = H('div');
    var info = H('span', { class: 'muted', style: { fontSize: '12px' } });
    var filterText = '', stufeMin = 'alle';
    var maxZeilen = 1500;
    var leerEl = H('div', { class: 'leer', text: opt.leerText || 'Noch keine Einträge.' });

    var pause = H('button', { class: 'btn klein', type: 'button', text: 'Pause', 'aria-pressed': 'false', onclick: function () {
      s.live = !s.live;
      pause.textContent = s.live ? 'Pause' : 'Weiter';
      pause.setAttribute('aria-pressed', s.live ? 'false' : 'true');
      zeigeInfo();
      if (s.live) { if (logTimer) clearTimeout(logTimer); hole(); }
    } });
    var takt = auswahl([['2000', 'alle 2 s'], ['3000', 'alle 3 s'], ['5000', 'alle 5 s'], ['10000', 'alle 10 s']], '3000');
    takt.setAttribute('aria-label', 'Abruf');
    takt.addEventListener('change', function () { s.takt = Number(takt.value) || 3000; zeigeInfo(); });
    var folgen = checkbox(true, 'Mitlaufen');
    folgen.box.addEventListener('change', function () { s.folgen = folgen.box.checked; if (s.folgen) unten(); });
    var suche = H('input', { type: 'search', placeholder: 'Filtern …', 'aria-label': 'Zeilen filtern', style: { minWidth: '200px' } });
    suche.addEventListener('input', function () { filterText = suche.value.trim().toLowerCase(); filtere(); });
    var leer = H('button', { class: 'btn klein', type: 'button', text: 'Anzeige leeren', onclick: function () { leerePane(); } });
    var stufeSel = null;
    if (opt.stufeFilter) {
      stufeSel = auswahl([['alle', 'Alle Stufen'], ['warn', 'Warnungen und Fehler'], ['fehler', 'Nur Fehler']], 'alle');
      stufeSel.setAttribute('aria-label', 'Stufe');
      stufeSel.addEventListener('change', function () { stufeMin = stufeSel.value; filtere(); });
    }
    var werkzeug = H('div', { class: 'filter', style: { margin: '0 0 8px' } }, opt.werkzeug || [], stufeSel, suche, pause, takt, folgen.label, leer, H('span', { class: 'grow' }), info);

    pane.addEventListener('scroll', function () {
      var nah = pane.scrollHeight - pane.scrollTop - pane.clientHeight < 28;
      if (nah !== s.folgen) { s.folgen = nah; folgen.box.checked = nah; }
    });
    function unten() { pane.scrollTop = pane.scrollHeight; }
    function stufeRang(st) { return st === 'FEHLER' || st === 'ERROR' || st === 'KRITISCH' ? 2 : st === 'WARN' || st === 'WARNUNG' || st === 'WARNING' ? 1 : 0; }
    function sichtbar(el) {
      if (filterText && (el.getAttribute('data-t') || '').indexOf(filterText) < 0) return false;
      if (stufeMin !== 'alle') {
        var rang = Number(el.getAttribute('data-r') || 0);
        if (stufeMin === 'warn' && rang < 1) return false;
        if (stufeMin === 'fehler' && rang < 2) return false;
      }
      return true;
    }
    function filtere() {
      Array.prototype.forEach.call(pane.children, function (el) { if (el !== leerEl) el.hidden = !sichtbar(el); });
      if (s.folgen) unten();
    }
    function leerePane() { leeren(pane); s.anzahl = 0; pane.appendChild(leerEl); zeigeInfo(); }
    function zeigeInfo() {
      info.textContent = s.archiv ? 'Archivdatei, keine Live-Anzeige - ' + s.anzahl + ' Zeilen' : (s.live ? 'Live, ' + (s.takt / 1000) + ' s' : 'Pausiert') + ' - ' + s.anzahl + ' Zeilen';
    }
    function hinzu(zeilen) {
      if (!zeilen.length) return;
      if (leerEl.parentNode === pane) pane.removeChild(leerEl);
      var frag = document.createDocumentFragment();
      zeilen.forEach(function (z) {
        z.el.setAttribute('data-t', String(z.text || '').toLowerCase());
        z.el.setAttribute('data-r', String(stufeRang(z.stufe)));
        if (!sichtbar(z.el)) z.el.hidden = true;
        frag.appendChild(z.el);
        s.anzahl++;
      });
      pane.appendChild(frag);
      while (pane.children.length > maxZeilen) { pane.removeChild(pane.firstChild); s.anzahl--; }
      if (s.folgen) unten();
    }
    function plane() {
      if (token !== logToken || s.archiv) return;
      if (logTimer) clearTimeout(logTimer);
      logTimer = setTimeout(hole, s.takt);
    }
    function hole() {
      if (token !== logToken) return;
      if (!s.live || s.archiv) return;
      if (document.visibilityState !== 'visible' || document.querySelector('dialog[open]')) { plane(); return; }
      api(opt.url(s.marke), { auto: true }).then(function (d) {
        if (token !== logToken) return;
        var r = opt.verarbeite(d);
        leeren(meld);
        if (r.hinweis) meld.appendChild(meldungBox('fehler', r.hinweis));
        if (r.zuruecksetzen) leerePane();
        hinzu(r.zeilen);
        s.marke = r.marke;
        s.geladen = true;
        if (r.archiv) s.archiv = true;
        if (!pane.children.length) pane.appendChild(leerEl);
        zeigeInfo();
      }).catch(function (e) {
        if (token !== logToken || e.anmeldung) return;
        leeren(meld).appendChild(meldungBox('fehler', e.message));
      }).then(function () { plane(); });
    }

    pane.appendChild(leerEl);
    zeigeInfo();
    hole();
    return H('div', null, werkzeug, meld, pane);
  }

  function logZeile(klasse, teile) {
    var el = H('div', { class: 'logzeile ' + (klasse || '') });
    teile.forEach(function (t) { el.appendChild(t); });
    return el;
  }
  function logSpan(klasse, text) { return H('span', { class: klasse, text: text }); }

  function logServer(datei, dateien) {
    var sel = H('select', { 'aria-label': 'Protokolldatei' });
    dateien.forEach(function (f) { sel.appendChild(H('option', { value: f.name, text: f.name + ' (' + bytesText(f.groesse) + ')' })); });
    if (datei) sel.value = datei;
    sel.addEventListener('change', function () { location.hash = '#/logs?q=server&datei=' + enc(sel.value); });
    var letzteStufe = '';
    return logAnsicht({
      werkzeug: [sel], stufeFilter: true, leerText: dateien.length ? 'Noch keine Einträge in dieser Datei.' : 'Es gibt noch keine Protokolldatei.',
      url: function (marke) { return '/api/logs/server?' + (datei ? 'datei=' + enc(datei) + '&' : '') + (marke === null ? 'zeilen=400' : 'ab=' + marke); },
      verarbeite: function (d) {
        if (d.zuruecksetzen) letzteStufe = '';
        var zeilen = [];
        if (d.gekuerzt && d.zeilen.length) zeilen.push({ el: logZeile('hinweis', [logSpan('lt', '... Es wurden Zeilen übersprungen, weil sehr viele neue Einträge angefallen sind ...')]), text: '', stufe: '' });
        d.zeilen.forEach(function (z) {
          var st = z.s || letzteStufe;
          if (z.s) letzteStufe = z.s;
          zeilen.push({ el: logZeile('lv-' + (st || 'INFO'), [logSpan('lz', z.z ? z.z.slice(11) : ''), logSpan('ls', z.s || ''), logSpan('lt', z.t)]), text: (z.z || '') + ' ' + (z.s || '') + ' ' + z.t, stufe: st });
        });
        return { marke: d.ende, zuruecksetzen: d.zuruecksetzen, zeilen: zeilen, archiv: !d.heute };
      }
    });
  }

  function logAuftraege() {
    var benutzerFeld = H('input', { type: 'search', placeholder: 'Benutzer (Konto oder Name) …', 'aria-label': 'Benutzer', style: { minWidth: '200px' } });
    var ansicht = null, host = H('div'), timer = null;
    function neu() {
      logStopp();
      leeren(host);
      var such = benutzerFeld.value.trim();
      host.appendChild(logAnsicht({
        werkzeug: [], leerText: 'Noch keine Druckaufträge gespeichert. Neue Aufträge erscheinen, sobald der Abruf des Windows-Protokolls sie gespeichert hat.',
        url: function (marke) { return '/api/logs/auftraege?' + (marke ? 'nach=' + marke : '') + (such ? '&benutzer=' + enc(such) : ''); },
        verarbeite: function (d) {
          var zeilen = d.eintraege.map(function (x) {
            var wer = x.name ? x.name + ' (' + x.benutzer + ')' : x.benutzer;
            var text = x.zeit + ' ' + wer + ' ' + x.drucker + ' ' + x.client + ' ' + x.dokument;
            return { el: logZeile('auftrag', [logSpan('lz', uhrzeitKurz(x.zeit)), logSpan('lb', wer), logSpan('ld', x.drucker), logSpan('ln', fmt(x.seiten) + ' S.'), logSpan('lc', x.client), logSpan('lt', x.dokument)]), text: text, stufe: '' };
          });
          var hinweis = '';
          var e = d.erfassung;
          if (e && !e.aktiv) hinweis = 'Die Erfassung ist ausgeschaltet. Es erscheinen keine neuen Aufträge (Einstellungen > Druckserver).';
          return { marke: d.letzte, zuruecksetzen: d.zuruecksetzen, zeilen: zeilen, hinweis: hinweis };
        }
      }));
    }
    benutzerFeld.addEventListener('input', function () { if (timer) clearTimeout(timer); timer = setTimeout(neu, 500); });
    neu();
    return H('div', null,
      H('div', { class: 'filter', style: { margin: '0 0 8px' } }, benutzerFeld, H('span', { class: 'muted', style: { fontSize: '12px' }, text: 'Der Filter gilt für die Anzeige der gespeicherten Aufträge.' })),
      host);
  }

  function logEreignisse() {
    var q = state.route.qs;
    var log = q.get('log') === 'admin' ? 'admin' : 'operational';
    var stufe = q.get('stufe') === 'warnung' ? 'warnung' : 'alle';
    var logSel = auswahl([['operational', 'Betrieb (Operational)'], ['admin', 'Administration (Admin)']], log);
    logSel.setAttribute('aria-label', 'Ereignisprotokoll');
    logSel.addEventListener('change', function () { location.hash = '#/logs?q=ereignisse&log=' + logSel.value + (stufe === 'warnung' ? '&stufe=warnung' : ''); });
    var stufeSel = auswahl([['alle', 'Alle Ereignisse'], ['warnung', 'Nur Warnungen und Fehler']], stufe);
    stufeSel.setAttribute('aria-label', 'Ereignisse');
    stufeSel.addEventListener('change', function () { location.hash = '#/logs?q=ereignisse&log=' + log + (stufeSel.value === 'warnung' ? '&stufe=warnung' : ''); });
    return logAnsicht({
      werkzeug: [logSel, stufeSel], stufeFilter: true,
      leerText: 'Keine Ereignisse. Ist das Protokoll in Windows eingeschaltet? Den Zustand zeigt Einstellungen > Druckserver.',
      url: function (marke) { return '/api/logs/ereignisse?log=' + log + (stufe === 'warnung' ? '&stufe=warnung' : '') + (marke ? '&nach=' + marke : ''); },
      verarbeite: function (d) {
        var zeilen = d.eintraege.map(function (x) {
          var st = x.ebene >= 1 && x.ebene <= 2 ? 'FEHLER' : x.ebene === 3 ? 'WARN' : 'INFO';
          return { el: logZeile('lv-' + st, [logSpan('lz', datumUhrzeit(x.zeit)), logSpan('ls', x.stufe || ''), logSpan('ln', '#' + x.nr), logSpan('lt', x.text)]), text: x.zeit + ' ' + x.stufe + ' ' + x.nr + ' ' + x.text, stufe: st };
        });
        return { marke: d.letzte, zuruecksetzen: d.zuruecksetzen, zeilen: zeilen };
      }
    });
  }

  function viewLogs() {
    var q = state.route.qs;
    var quelle = q.get('q') || 'server';
    if (['server', 'auftraege', 'ereignisse'].indexOf(quelle) < 0) quelle = 'server';
    var root = H('div');
    var nav = H('nav', { class: 'unternav', 'aria-label': 'Protokolle' });
    [['server', 'Server-Protokoll'], ['auftraege', 'Druckaufträge'], ['ereignisse', 'Windows-Druckdienst']].forEach(function (t) {
      nav.appendChild(H('a', { href: '#/logs?q=' + t[0], text: t[1], 'aria-current': t[0] === quelle ? 'page' : null }));
    });
    root.appendChild(nav);
    var hilfe = {
      server: 'Das Protokoll dieses Servers (Datei im Ordner logs), live mitgelesen.',
      auftraege: 'Die gespeicherten Druckaufträge aller Benutzer, neueste unten. Neue Aufträge erscheinen, sobald der Abruf des Windows-Protokolls sie gespeichert hat.',
      ereignisse: 'Das Ereignisprotokoll des Windows-Druckdienstes direkt vom Druckserver, ohne Umweg über die Datenbank.'
    };
    root.appendChild(H('div', { class: 'muted', style: { fontSize: '12px', margin: '0 0 10px' }, text: hilfe[quelle] + ' Die Protokolle enthalten Konten und Dokumentnamen und sind nur für Administratoren sichtbar.' }));
    if (quelle === 'auftraege') { root.appendChild(logAuftraege()); return Promise.resolve(root); }
    if (quelle === 'ereignisse') { root.appendChild(logEreignisse()); return Promise.resolve(root); }
    var renderToken = state.token;
    return api('/api/logs/dateien').then(function (r) {
      // Wurde inzwischen eine andere Seite aufgerufen, keine Anzeige mehr starten (sie würde im Hintergrund weiter abrufen)
      if (renderToken !== state.token) return root;
      var dateien = arr(r.dateien);
      var datei = q.get('datei') || (dateien.length ? dateien[0].name : '');
      root.appendChild(logServer(datei, dateien));
      return root;
    });
  }

  // ---------- Routen ----------
  var ROUTEN = [
    { re: /^\/uebersicht$/, nav: '/uebersicht', filter: { datum: true, standort: true, geraet: true }, api: function () { return '/api/uebersicht?' + filterQs(); }, view: viewUebersicht },
    { re: /^\/geraete$/, nav: '/geraete', filter: { datum: true, standort: true, geraet: true }, api: function () { return '/api/geraete?' + filterQs(); }, view: viewGeraete },
    { re: /^\/geraet\/(\d+)$/, nav: '/geraete', filter: { datum: true }, api: function (m) { return '/api/geraet/' + m[1] + '?' + filterQs({ standort: false, geraet: false }); }, view: viewGeraet },
    { re: /^\/material$/, nav: '/material', filter: { standort: true, geraet: true }, api: function () { return '/api/material?' + filterQs({ datum: false }); }, view: viewMaterial },
    { re: /^\/fehler$/, nav: '/fehler', filter: { datum: true, standort: true, geraet: true }, api: function () { return '/api/fehler?' + filterQs(); }, view: viewFehler },
    { re: /^\/benutzer$/, nav: '/benutzer', filter: { datum: true }, standortNamen: true, api: function () { return '/api/benutzer/uebersicht?' + benutzerQs(); }, view: viewBenutzer },
    { re: /^\/benutzer\/liste$/, nav: '/benutzer', filter: { datum: true }, standortNamen: true, api: function () { return '/api/benutzer/liste?' + benutzerQs(); }, view: viewBenutzerListe },
    { re: /^\/benutzer\/detail$/, nav: '/benutzer', filter: { datum: true }, api: function () { return '/api/benutzer/detail?' + benutzerQs({ drucker: '', gruppe: '', benutzer: state.route.qs.get('benutzer') || '' }); }, view: viewBenutzerDetail },
    { re: /^\/logs$/, nav: '/logs', filter: null, logs: true },
    { re: /^\/einstellungen(?:\/(\w+))?$/, nav: '/einstellungen', filter: null, einstellungen: true }
  ];

  function buildNav(aktiv) {
    var nav = leeren(document.getElementById('nav'));
    var punkte = [['/uebersicht', 'Übersicht'], ['/geraete', 'Geräte'], ['/material', 'Material'], ['/fehler', 'Fehler']];
    // Benutzerstatistik und Live-Protokolle enthalten personenbezogene Daten: nur Administratoren sehen den Menüpunkt
    if (state.meta.admin) { punkte.push(['/benutzer', 'Benutzer']); punkte.push(['/logs', 'Logs']); }
    punkte.push(['/einstellungen', 'Einstellungen']);
    punkte.forEach(function (p) {
      var href = p[0] === '/einstellungen' ? '#/einstellungen/allgemein'
        : p[0] === '/logs' ? '#/logs?q=server'
        : p[0] === '/benutzer' ? '#/benutzer?' + filterQs({ standort: false, geraet: false })
        : '#' + p[0] + '?' + filterQs({ geraet: p[0] === '/geraete' ? false : undefined });
      nav.appendChild(H('a', { href: href, text: p[1], 'aria-current': p[0] === aktiv ? 'page' : null }));
    });
  }

  function kopfAktualisieren() {
    var t = state.meta.titel;
    document.getElementById('titel').textContent = t;
    document.title = t;
    // Angezeigt wird der Name aus dem Active Directory, das Konto steht im Tooltip
    var ben = document.getElementById('benutzer');
    ben.textContent = state.meta.anzeigename || state.meta.benutzer;
    ben.title = state.meta.anzeigename ? state.meta.benutzer : '';
    var ab = document.getElementById('abmeldenBtn');
    if (ab) ab.hidden = state.meta.auth !== 'Login';
  }

  function geruest() {
    if (!document.getElementById('inhalt')) {
      leeren(mainEl);
      mainEl.appendChild(H('div', { id: 'filterzeile' }));
      mainEl.appendChild(H('div', { class: 'inhalt', id: 'inhalt' }, H('div', { class: 'leer', text: 'Lade Daten ...' })));
    }
  }

  function render(automatisch) {
    if (loginOffen) return;
    Tip.hide();
    logStopp();
    var r = parseHash();
    var route = null, m = null;
    for (var i = 0; i < ROUTEN.length; i++) { m = ROUTEN[i].re.exec(r.path); if (m) { route = ROUTEN[i]; break; } }
    if (!route) { location.hash = '#/uebersicht'; return; }
    state.route = { path: r.path, qs: r.qs };
    ladeFilter(r.qs);
    buildNav(route.nav);
    geruest();
    baueFilter(route);
    var token = ++state.token;
    var inhalt = document.getElementById('inhalt');
    mainEl.classList.add('laedt');
    var aktiv = document.querySelector('#nav a[aria-current="page"]');
    var lader = Lader.start({ name: 'Lade ' + (aktiv ? aktiv.textContent : 'Daten'), schluessel: route.nav || r.path, still: !!automatisch });
    // Antwort des Servers ist da: ab jetzt wird nur noch die Seite aufgebaut
    function aufbauen(d) { lader.stufe('aufbau'); return route.view(d); }

    var lade = route.einstellungen ? viewEinstellungen(m[1] || 'allgemein') : route.logs ? viewLogs()
      : route.standortNamen ? Promise.all([api(route.api(m), { auto: !!automatisch }), ladeStandortNamen()]).then(function (r) { return aufbauen(r[0]); })
      : api(route.api(m), { auto: !!automatisch }).then(aufbauen);
    lade.then(function (knoten) {
      if (token !== state.token) return;
      leeren(inhalt).appendChild(knoten);
      state.stand = new Date();
      var st = document.getElementById('stand');
      if (st) st.textContent = 'Stand ' + pad(state.stand.getHours()) + ':' + pad(state.stand.getMinutes());
      lader.fertig();
    }).catch(function (e) {
      if (token !== state.token || e.anmeldung || loginOffen) return;
      leeren(inhalt).appendChild(fehlerBox(e.message, function () { render(); }));
      lader.fehler();
    }).then(function () { if (token === state.token) mainEl.classList.remove('laedt'); });
  }

  function autoAktualisieren() {
    if (state.timer) clearInterval(state.timer);
    var s = state.meta.autoRefresh;
    if (!s || s < 15) return;
    state.timer = setInterval(function () {
      if (document.visibilityState !== 'visible') return;
      if (document.querySelector('dialog[open]')) return;
      if (state.route && /^\/(einstellungen|logs)/.test(state.route.path)) return;
      render(true);
    }, s * 1000);
  }

  // ---------- Anmeldung ----------
  function loginMeldung(art, text) {
    if (!loginFehlerEl) return;
    leeren(loginFehlerEl);
    if (text) loginFehlerEl.appendChild(meldungBox(art, text));
  }

  // Zeigt die Anmeldeseite anstelle der Oberflaeche (nur einmal, auch bei mehreren gleichzeitigen 401)
  function zeigeLogin() {
    if (loginOffen) return;
    loginOffen = true;
    logStopp();
    if (state.timer) { clearInterval(state.timer); state.timer = null; }
    state.token++;
    state.meta = null;
    state.standortNamen = null;
    Tip.hide();
    Array.prototype.forEach.call(document.querySelectorAll('dialog[open]'), function (d) { try { d.close(); } catch (e) { /* schon geschlossen */ } });
    Lader.stopp();
    document.body.classList.add('login');
    leeren(document.getElementById('nav'));
    document.getElementById('benutzer').textContent = '';
    document.getElementById('benutzer').title = '';
    var ab = document.getElementById('abmeldenBtn');
    if (ab) ab.hidden = true;
    mainEl.classList.remove('laedt');
    baueLogin();
  }

  function baueLogin() {
    var titel = H('h1', { text: document.title || 'PrintStat' });
    var unter = H('div', { class: 'sub', text: 'Bitte melden Sie sich mit Ihrem Active-Directory-Konto an.' });
    var warnung = H('div');
    var fehler = H('div', { class: 'login-meldung', 'aria-live': 'polite' });
    var benutzer = H('input', { type: 'text', id: 'loginBenutzer', name: 'username', autocomplete: 'username', autocapitalize: 'none', spellcheck: 'false', maxlength: 256 });
    var kennwort = H('input', { type: 'password', id: 'loginKennwort', name: 'password', autocomplete: 'current-password', maxlength: 256 });
    var knopf = H('button', { class: 'btn primary', type: 'submit', text: 'Anmelden' });
    var form = H('form', { class: 'login-form', novalidate: 'novalidate' },
      H('div', { class: 'login-feld' }, H('label', { for: 'loginBenutzer', text: 'Benutzername' }), benutzer),
      H('div', { class: 'login-feld' }, H('label', { for: 'loginKennwort', text: 'Kennwort' }), kennwort),
      fehler,
      H('div', { class: 'aktionen' }, knopf));
    var hilfe = H('div', { class: 'hilfe', text: 'Erlaubt sind Name, DOMÄNE\\Name oder Name@domäne.' });
    var karte = H('section', { class: 'card login-karte' }, titel, unter, warnung, form, hilfe);
    leeren(mainEl).appendChild(H('div', { class: 'login-seite' }, karte));
    loginFehlerEl = fehler;

    form.addEventListener('submit', function (e) {
      e.preventDefault();
      var name = benutzer.value.trim();
      if (!name || !kennwort.value) {
        loginMeldung('fehler', 'Bitte Benutzername und Kennwort eingeben.');
        (name ? kennwort : benutzer).focus();
        return;
      }
      knopf.disabled = true; benutzer.disabled = true; kennwort.disabled = true;
      loginMeldung('ok', 'Anmeldung läuft ...');
      api('/api/anmelden', { method: 'POST', body: { benutzer: name, kennwort: kennwort.value }, ohneLogin: true }).then(function () {
        kennwort.value = '';
        return starte();
      }).then(function (ok) {
        // Meldung "Anmeldung laeuft" steht noch: die Sitzung wurde nicht uebernommen (z. B. Cookies gesperrt)
        if (ok === false && loginOffen && loginFehlerEl && loginFehlerEl.textContent === 'Anmeldung läuft ...') {
          loginMeldung('fehler', 'Die Anmeldung wurde angenommen, die Sitzung aber nicht übernommen. Sind Cookies für diese Seite erlaubt?');
        }
      }).catch(function (er) {
        kennwort.value = '';
        loginMeldung('fehler', er.message);
      }).then(function () {
        if (!loginOffen) return;
        knopf.disabled = false; benutzer.disabled = false; kennwort.disabled = false;
        (benutzer.value ? kennwort : benutzer).focus();
      });
    });

    // Titel, Domaene und Hinweis zur unverschluesselten Verbindung vom Server holen
    api('/api/anmeldung', { ohneLogin: true }).then(function (d) {
      if (!d || !loginOffen) return;
      if (d.titel) { titel.textContent = d.titel; document.title = d.titel; }
      if (d.domaene) unter.textContent = 'Bitte melden Sie sich mit Ihrem Konto der Domäne ' + d.domaene + ' an.';
      if (!d.sicher && !d.lokal) {
        warnung.appendChild(H('div', { class: 'banner ' + (d.nurHttps ? 'crit' : 'warn'), text: d.nurHttps ? 'Die Anmeldung ist nur über HTTPS erlaubt. Bitte rufen Sie diese Seite mit https:// auf.' : 'Diese Verbindung ist nicht verschlüsselt (HTTP). Das Kennwort würde im Netz lesbar übertragen. Verwenden Sie nach Möglichkeit die HTTPS-Adresse.' }));
      }
      if (d.angemeldet) starte();
    }).catch(function () { /* die Anmeldeseite funktioniert auch ohne diese Angaben */ });
    setTimeout(function () { benutzer.focus(); }, 0);
  }

  // Meta laden und die Oberflaeche aufbauen. Ergebnis: true = geladen, false = Anmeldung noetig oder Fehler
  function starte() {
    var lader = Lader.start({ name: 'PrintStat wird gestartet', schluessel: 'start' });
    return api('/api/meta').then(function (m) {
      state.meta = m;
      if (m.anfrageKopf) kopfName = m.anfrageKopf;
      loginOffen = false;
      loginFehlerEl = null;
      document.body.classList.remove('login');
      leeren(mainEl);
      kopfAktualisieren();
      autoAktualisieren();
      render();
      updateHinweisLaden(true);
      return true;
    }).catch(function (e) {
      if (e.anmeldung) return false;
      if (loginOffen) { Lader.stopp(); loginMeldung('fehler', e.message); return false; }
      leeren(mainEl).appendChild(fehlerBox(e.message, function () { location.reload(); }));
      lader.fehler();
      return false;
    });
  }

  function abmelden() {
    var ab = document.getElementById('abmeldenBtn');
    var problem = '';
    if (ab) ab.disabled = true;
    api('/api/abmelden', { method: 'POST', body: {}, ohneLogin: true }).catch(function (er) { problem = er.message; }).then(function () {
      if (ab) ab.disabled = false;
      updateHinweisSetzen(null);
      zeigeLogin();
      if (problem) loginMeldung('fehler', 'Die Abmeldung konnte dem Server nicht mitgeteilt werden: ' + problem);
    });
  }

  // ---------- Farbschema ----------
  function themeLaden() {
    var t = null;
    try { t = localStorage.getItem('ds-theme'); } catch (e) { t = null; }
    if (t === 'light' || t === 'dark') document.documentElement.setAttribute('data-theme', t);
    var btn = document.getElementById('themeBtn');
    function beschrifte() { var a = document.documentElement.getAttribute('data-theme'); btn.textContent = a === 'dark' ? 'Dunkel' : a === 'light' ? 'Hell' : 'Auto'; }
    btn.addEventListener('click', function () {
      var a = document.documentElement.getAttribute('data-theme');
      var n = a === null ? 'dark' : a === 'dark' ? 'light' : null;
      if (n) document.documentElement.setAttribute('data-theme', n); else document.documentElement.removeAttribute('data-theme');
      try { if (n) localStorage.setItem('ds-theme', n); else localStorage.removeItem('ds-theme'); } catch (e) { /* ohne Speicher */ }
      beschrifte();
    });
    beschrifte();
  }

  // ---------- Start ----------
  themeLaden();
  document.getElementById('abmeldenBtn').addEventListener('click', abmelden);
  window.addEventListener('hashchange', function () { render(); });
  window.addEventListener('scroll', function () { Tip.hide(); }, { passive: true });
  starte();
})();
