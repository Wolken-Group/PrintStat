/* Copyright (c) 2026 Phillip Steffenhagen / bit-Systemberatung. */
/* Diagramme als SVG ohne Abhaengigkeiten. Farben kommen aus den CSS-Variablen (style.css), Texte immer per textContent. */
(function (global) {
  'use strict';

  var SVGNS = 'http://www.w3.org/2000/svg';
  var nf0 = new Intl.NumberFormat('de-DE', { maximumFractionDigits: 0 });
  var nf1 = new Intl.NumberFormat('de-DE', { maximumFractionDigits: 1, minimumFractionDigits: 1 });
  var nfCompact = new Intl.NumberFormat('de-DE', { notation: 'compact', maximumFractionDigits: 1 });

  // ---------- Hilfen ----------
  function fmt(n) { return (n === null || n === undefined || isNaN(n)) ? '-' : nf0.format(n); }
  function fmt1(n) { return (n === null || n === undefined || isNaN(n)) ? '-' : nf1.format(n); }
  function fmtAxis(n, max) { return max >= 1000000 ? nfCompact.format(n) : nf0.format(n); }

  function parseKey(k) {
    var m = /^(\d{4})-(\d{2})-(\d{2})/.exec(String(k));
    return m ? new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])) : null;
  }
  var MONATE = ['Jan', 'Feb', 'Mär', 'Apr', 'Mai', 'Jun', 'Jul', 'Aug', 'Sep', 'Okt', 'Nov', 'Dez'];
  var TAGE = ['So', 'Mo', 'Di', 'Mi', 'Do', 'Fr', 'Sa'];
  function pad(n) { return (n < 10 ? '0' : '') + n; }
  function fmtTag(k) { var d = parseKey(k); return d ? pad(d.getDate()) + '.' + pad(d.getMonth() + 1) + '.' : String(k); }
  function fmtTagLang(k) { var d = parseKey(k); return d ? TAGE[d.getDay()] + ', ' + pad(d.getDate()) + '.' + pad(d.getMonth() + 1) + '.' + d.getFullYear() : String(k); }
  function fmtMonat(k) { var d = parseKey(k); return d ? MONATE[d.getMonth()] + ' ' + String(d.getFullYear()).slice(2) : String(k); }
  function isoWoche(d) {
    var t = new Date(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()));
    var tag = t.getUTCDay() || 7;
    t.setUTCDate(t.getUTCDate() + 4 - tag);
    var start = new Date(Date.UTC(t.getUTCFullYear(), 0, 1));
    return Math.ceil(((t - start) / 86400000 + 1) / 7);
  }
  // Beschriftung je Zeitraster: tag | woche | monat
  function keyLabels(raster) {
    if (raster === 'monat') return { tick: fmtMonat, title: function (k) { var d = parseKey(k); return d ? MONATE[d.getMonth()] + ' ' + d.getFullYear() : k; } };
    if (raster === 'woche') return { tick: fmtTag, title: function (k) { var d = parseKey(k); return d ? 'KW ' + isoWoche(d) + ' ab ' + fmtTag(k) + d.getFullYear() : k; } };
    return { tick: fmtTag, title: fmtTagLang };
  }

  function h(tag, attrs) {
    var el = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v === null || v === undefined || v === false) return;
        if (k === 'class') el.className = v;
        else if (k === 'text') el.textContent = v;
        else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
        else if (k.slice(0, 2) === 'on' && typeof v === 'function') el.addEventListener(k.slice(2), v);
        else el.setAttribute(k, v === true ? '' : v);
      });
    }
    for (var i = 2; i < arguments.length; i++) append(el, arguments[i]);
    return el;
  }
  function append(el, c) {
    if (c === null || c === undefined || c === false) return;
    if (Array.isArray(c)) { c.forEach(function (x) { append(el, x); }); return; }
    el.appendChild(typeof c === 'object' ? c : document.createTextNode(String(c)));
  }
  function s(tag, attrs) {
    var el = document.createElementNS(SVGNS, tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v === null || v === undefined) return;
        if (k === 'text') el.textContent = v;
        else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
        else el.setAttribute(k, v);
      });
    }
    return el;
  }

  // ---------- Tooltip (ein Element fuer alles) ----------
  var Tip = {
    el: null,
    get: function () { if (!this.el) this.el = document.getElementById('tooltip'); return this.el; },
    // kopf: Text, zeilen: [{farbe, name, wert}], fuss: Hinweis unter den Zeilen (optional)
    show: function (kopf, zeilen, x, y, fuss) {
      var t = this.get();
      if (!t) return;
      t.textContent = '';
      if (kopf) t.appendChild(h('div', { class: 'tt-kopf', text: kopf }));
      (zeilen || []).forEach(function (z) {
        var row = h('div', { class: 'tt-zeile' });
        if (z.farbe) row.appendChild(h('i', { style: { background: z.farbe } }));
        row.appendChild(h('b', { text: z.wert }));
        if (z.name) row.appendChild(h('span', { text: z.name }));
        t.appendChild(row);
      });
      if (fuss) t.appendChild(h('div', { class: 'tt-fuss', text: fuss }));
      t.style.display = 'block';
      var w = t.offsetWidth, hh = t.offsetHeight;
      var px = x + 14, py = y + 14;
      if (px + w > window.innerWidth - 8) px = Math.max(8, x - w - 14);
      if (py + hh > window.innerHeight - 8) py = Math.max(8, y - hh - 14);
      t.style.left = px + 'px';
      t.style.top = py + 'px';
    },
    hide: function () { var t = this.get(); if (t) t.style.display = 'none'; }
  };

  function niceScale(max, ticks) {
    if (!(max > 0)) return { max: 1, step: 0.25, n: 4 };
    var raw = max / ticks;
    var mag = Math.pow(10, Math.floor(Math.log10(raw)));
    var norm = raw / mag;
    var step = (norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 5 ? 5 : 10) * mag;
    var top = Math.ceil(max / step - 1e-9) * step;
    return { max: top, step: step, n: Math.round(top / step) };
  }

  function legende(series) {
    var l = h('div', { class: 'legende' });
    series.forEach(function (se) {
      l.appendChild(h('span', null, h('i', { class: se.linie ? 'linie' : '', style: { background: se.color } }), se.name));
    });
    return l;
  }

  // ---------- Detailfeld unter einem Diagramm ----------
  // Zeigt zu einem angeklickten Wert die Einzelheiten. spec: {titel, sub, zeilen[{farbe, name, wert, anteil}], fakten[[Name, Text]],
  //   aktionen[{text, href | onKlick}], knoten (eigener Inhalt, wird unter den Fakten angefuegt)}
  // Rueckgabe: {el, zeige(spec), schliesse(), offen()}; onSchliesse wird beim Schliessen (auch durch den Knopf) aufgerufen.
  function detailFeld(onSchliesse) {
    var el = h('div', { class: 'chart-detail', 'aria-live': 'polite' });
    el.style.display = 'none';
    var api = { el: el };
    api.offen = function () { return el.style.display !== 'none'; };
    api.schliesse = function (still) {
      while (el.firstChild) el.removeChild(el.firstChild);
      el.style.display = 'none';
      if (onSchliesse && !still) onSchliesse();
    };
    api.zeige = function (spec) {
      while (el.firstChild) el.removeChild(el.firstChild);
      el.style.display = '';
      var zu = h('button', { type: 'button', class: 'linkknopf', text: 'Schließen', 'aria-label': 'Details schließen' });
      zu.addEventListener('click', function () { api.schliesse(); });
      el.appendChild(h('div', { class: 'chart-detail-kopf' }, h('b', { text: spec.titel || '' }), spec.sub ? h('span', { class: 'muted', text: spec.sub }) : null, zu));
      if (spec.zeilen && spec.zeilen.length) {
        var tb = h('tbody');
        spec.zeilen.forEach(function (z) {
          tb.appendChild(h('tr', null,
            h('td', null, z.farbe ? h('i', { class: 'farbe', style: { background: z.farbe } }) : null, z.name),
            h('td', { class: 'num', text: z.wert }),
            h('td', { class: 'num muted', text: z.anteil || '' })));
        });
        el.appendChild(h('table', { class: 'chart-detail-tab' }, tb));
      }
      if (spec.fakten && spec.fakten.length) {
        var dl = h('dl', { class: 'chart-detail-fakten' });
        spec.fakten.forEach(function (f) { dl.appendChild(h('dt', { text: f[0] })); dl.appendChild(h('dd', { text: f[1] })); });
        el.appendChild(dl);
      }
      if (spec.knoten) el.appendChild(spec.knoten);
      if (spec.aktionen && spec.aktionen.length) {
        var ak = h('div', { class: 'detail-aktionen' });
        spec.aktionen.forEach(function (a) {
          if (a.href) ak.appendChild(h('a', { class: 'btn klein', href: a.href, text: a.text }));
          else {
            var b = h('button', { type: 'button', class: 'btn klein', text: a.text });
            b.addEventListener('click', a.onKlick);
            ak.appendChild(b);
          }
        });
        el.appendChild(ak);
      }
    };
    return api;
  }
  // Rang eines Werts in einer Liste (1 = hoechster Wert; gleiche Werte teilen sich den Rang)
  function rangVon(werte, i) {
    var r = 1;
    werte.forEach(function (w) { if (w > werte[i]) r++; });
    return r;
  }
  // Unterschied zweier Werte als Text: "+12 Seiten (+5 %)", ohne Prozent, wenn der Vergleichswert 0 ist
  function unterschied(wert, vergleich, f, einheit) {
    var d = wert - vergleich, fm = f || fmt;
    if (d === 0) return 'unverändert';
    var t = (d > 0 ? '+' : d < 0 ? '\u2212' : '') + fm(Math.abs(d)) + (einheit || '');
    if (vergleich > 0 && d !== 0) t += ' (' + (d > 0 ? '+' : '\u2212') + fmt1(Math.abs(100 * d / vergleich)) + ' %)';
    return t;
  }

  // ---------- Zeitdiagramm: Saeulen (gestapelt) oder Linien ----------
  // opts: labels[], xTick(key), xTitle(key), series[{name,color,values[]}], kind 'saeulen'|'linie', flaeche, yMax, yFmt, einheit, hoehe, wertMax,
  //       onKlick(index): Klick (oder Enter bzw. Leertaste) auf einen Wert, auswahl: Index des markierten Werts (Saeulen)
  //       Ohne onKlick zeigt ein Klick (oder Enter) die Einzelheiten des Werts unter dem Diagramm (detailFeld): Wert je Reihe, Anteil,
  //       Rang, Vergleich mit Durchschnitt und Vorwert. aktionen(index): Liste von {text, href | onKlick} als Knoepfe dazu,
  //       vorName: Name des Vorwerts ("Vortag", "Vorwoche"), anteil: false laesst den Anteil am Zeitraum weg (bei Durchschnitten),
  //       detail: false schaltet das Feld ab.
  // Die Rueckgabe hat waehle(index) zum Setzen der Markierung von aussen (-1 = keine).
  function zeitChart(opts) {
    var wrap = h('div', { class: 'chart' });
    var series = opts.series || [];
    var labels = opts.labels || [];
    var n = labels.length;
    var kind = opts.kind || 'saeulen';
    var yFmt = opts.yFmt || fmt;
    var height = opts.hoehe || 220;
    var legendEl = series.length > 1 ? legende(series.map(function (x) { return { name: x.name, color: x.color, linie: kind === 'linie' }; })) : null;
    if (legendEl) wrap.appendChild(legendEl);
    var svg = null;
    var cur = -1;
    var sel = (typeof opts.auswahl === 'number' && opts.auswahl >= 0 && opts.auswahl < n) ? opts.auswahl : -1;
    var selBand = null, selX = null, selKreuz = null;
    var detail = (!opts.onKlick && opts.detail !== false && n > 0) ? detailFeld(function () { sel = -1; markiere(); }) : null;
    if (detail) wrap.appendChild(detail.el);
    var klickbar = !!(opts.onKlick || detail);
    function markiere() {
      if (selBand) { if (sel >= 0) { selBand.setAttribute('x', selX(sel)); selBand.setAttribute('visibility', 'visible'); } else selBand.setAttribute('visibility', 'hidden'); }
      if (selKreuz) { if (sel >= 0) { selKreuz.setAttribute('x1', selKreuzX(sel)); selKreuz.setAttribute('x2', selKreuzX(sel)); selKreuz.setAttribute('visibility', 'visible'); } else selKreuz.setAttribute('visibility', 'hidden'); }
    }
    var selKreuzX = null;

    function summe(i) { var t = 0; series.forEach(function (se) { t += Number(se.values[i]) || 0; }); return t; }

    // Einzelheiten zu einem Wert: Wert je Reihe, bei Saeulen mit Anteil an der Summe, dazu Anteil am Zeitraum, Rang und Vergleiche
    function detailSpec(idx) {
      var einh = opts.einheit || '';
      var titel = opts.xTitle ? opts.xTitle(labels[idx]) : String(labels[idx]);
      var saeulen = kind === 'saeulen';
      var gesamt = saeulen ? summe(idx) : 0;
      var zeilen = series.map(function (se) {
        var v = se.values[idx], leer = (v === null || v === undefined);
        return { farbe: se.color, name: se.name, wert: leer ? '-' : yFmt(Number(v)) + einh, anteil: (saeulen && series.length > 1 && !leer && gesamt > 0) ? fmt1(100 * Number(v) / gesamt) + ' %' : '' };
      });
      if (saeulen && series.length > 1) zeilen.push({ farbe: null, name: 'Summe', wert: yFmt(gesamt) + einh, anteil: '' });
      var fakten = [];
      // Vergleichsreihe: bei Saeulen die Summe, bei einer Linie die Reihe selbst (mehrere Linien: je Reihe der Vorwert)
      var vorName = opts.vorName || 'Vorheriger Wert';
      function reihenWerte(se) { return labels.map(function (x, i) { var v = se.values[i]; return (v === null || v === undefined) ? null : Number(v); }); }
      if (saeulen || series.length === 1) {
        var werte = saeulen ? labels.map(function (x, i) { return summe(i); }) : reihenWerte(series[0]);
        var wert = werte[idx];
        var gueltig = werte.filter(function (w) { return w !== null; });
        if (wert !== null) {
          var total = 0; gueltig.forEach(function (w) { total += w; });
          if (opts.anteil !== false && saeulen && series.length === 1 && total > 0 && n > 1) fakten.push(['Anteil am Zeitraum', fmt1(100 * wert / total) + ' % von ' + yFmt(total) + einh]);
          if (gueltig.length > 1) {
            var rang = rangVon(gueltig, gueltig.indexOf(wert));
            var hoechst = Math.max.apply(null, gueltig), niedrig = Math.min.apply(null, gueltig);
            fakten.push(['Rang', rang === 1 && hoechst !== niedrig ? 'Höchster Wert von ' + gueltig.length + ' Werten' : rang + ' von ' + gueltig.length + (wert === niedrig && hoechst !== niedrig ? ' (niedrigster Wert)' : '')]);
            var mw = total / gueltig.length;
            var abw = mw > 0 ? 100 * (wert - mw) / mw : 0;
            fakten.push(['Durchschnitt', fmt1(mw) + einh + (mw > 0 ? (Math.abs(abw) < 0.5 ? ' (dieser Wert liegt im Durchschnitt)' : ' (dieser Wert liegt ' + fmt1(Math.abs(abw)) + ' % ' + (abw > 0 ? 'darüber' : 'darunter') + ')') : '')]);
          }
          var vor = -1;
          for (var q = idx - 1; q >= 0; q--) { if (werte[q] !== null) { vor = q; break; } }
          if (vor >= 0) fakten.push(['Gegenüber ' + vorName, unterschied(wert, werte[vor], yFmt, einh) + ', ' + vorName + ': ' + yFmt(werte[vor]) + einh]);
        }
      } else {
        series.forEach(function (se) {
          var w = reihenWerte(se), v = w[idx];
          if (v === null) return;
          for (var q = idx - 1; q >= 0; q--) {
            if (w[q] !== null) { fakten.push([se.name + ': gegenüber ' + vorName, unterschied(v, w[q], yFmt, einh)]); break; }
          }
        });
      }
      return { titel: titel, zeilen: zeilen, fakten: fakten, aktionen: opts.aktionen ? opts.aktionen(idx) : null };
    }

    function draw() {
      if (svg) wrap.removeChild(svg);
      var width = Math.max(260, wrap.clientWidth || 600);
      var m = { l: 46, r: 10, t: 12, b: 26 };
      var pw = width - m.l - m.r, ph = height - m.t - m.b;
      svg = s('svg', { viewBox: '0 0 ' + width + ' ' + height, width: width, height: height, role: 'img', tabindex: 0 });
      svg.setAttribute('aria-label', (opts.titel || 'Diagramm') + ': ' + n + ' Werte. Mit den Pfeiltasten durch die Werte gehen.' + (klickbar ? ' Mit der Eingabetaste die Daten dahinter öffnen.' : ''));

      var max = 0, hatWerte = false;
      for (var i = 0; i < n; i++) {
        var v = kind === 'saeulen' ? summe(i) : Math.max.apply(null, series.map(function (se) { return Number(se.values[i]) || 0; }).concat([0]));
        if (v > max) max = v;
        if (v > 0) hatWerte = true;
      }
      if (opts.yMax) max = opts.yMax;
      var sc = niceScale(max, 4);
      if (opts.yMax) sc = { max: opts.yMax, step: opts.yMax / 4, n: 4 };
      var yPos = function (v) { return m.t + ph - (v / sc.max) * ph; };
      var slot = n > 0 ? pw / n : pw;
      var xMid = function (i) { return m.l + slot * (i + 0.5); };
      var bandW = Math.min(Math.max(2, slot), 120);      // bei wenigen Werten nicht die ganze Flaeche fuellen

      // Raster und Achsentext
      for (var g = 0; g <= sc.n; g++) {
        var gv = g * sc.step, gy = Math.round(yPos(gv)) + 0.5;
        svg.appendChild(s('line', { class: g === 0 ? 'achse' : 'gitter', x1: m.l, x2: m.l + pw, y1: gy, y2: gy }));
        svg.appendChild(s('text', { x: m.l - 8, y: gy + 4, 'text-anchor': 'end', text: fmtAxis(gv, sc.max) + (opts.einheit || '') }));
      }
      var maxLab = Math.max(1, Math.floor(pw / 58));
      var stepX = Math.max(1, Math.ceil(n / maxLab));
      for (var xi = 0; xi < n; xi += stepX) {
        svg.appendChild(s('text', { x: xMid(xi), y: height - 7, 'text-anchor': 'middle', text: opts.xTick ? opts.xTick(labels[xi]) : String(labels[xi]) }));
      }

      var band = s('rect', { class: 'band', y: m.t, height: ph, width: bandW, x: 0, visibility: 'hidden' });
      var kreuz = s('line', { class: 'fadenkreuz', y1: m.t, y2: m.t + ph, visibility: 'hidden' });
      var punkte = [];

      if (kind === 'saeulen') {
        // Markierter Balken (Auswahl per Klick): bleibt stehen, auch wenn die Maus weiterwandert
        selBand = s('rect', { class: 'band gewaehlt', y: m.t, height: ph, width: bandW, x: 0, visibility: 'hidden' });
        selX = function (idx) { return xMid(idx) - bandW / 2; };
        if (sel >= 0) { selBand.setAttribute('x', selX(sel)); selBand.setAttribute('visibility', 'visible'); }
        svg.appendChild(selBand);
        svg.appendChild(band);
        var bw = Math.min(24, Math.max(2, slot * 0.7));
        var maxIdx = -1, maxVal = 0;
        for (var c = 0; c < n; c++) {
          var base = 0, x0 = xMid(c) - bw / 2;
          var letzte = -1;
          for (var q = 0; q < series.length; q++) { if ((Number(series[q].values[c]) || 0) > 0) letzte = q; }
          for (var k = 0; k < series.length; k++) {
            var val = Number(series[k].values[c]) || 0;
            if (val <= 0) continue;
            var yTop = yPos(base + val), yBot = yPos(base);
            if (base > 0) yBot -= 2;                        // 2 px Luecke zwischen den Segmenten
            var hh = Math.max(1, yBot - yTop);
            var cls = 'marke t' + ((k % 2) + 1);
            var el;
            if (k === letzte && hh >= 3) {
              var r = Math.min(4, hh, bw / 2);
              el = s('path', { class: cls, d: 'M' + x0 + ',' + (yTop + hh) + ' L' + x0 + ',' + (yTop + r) + ' Q' + x0 + ',' + yTop + ' ' + (x0 + r) + ',' + yTop + ' L' + (x0 + bw - r) + ',' + yTop + ' Q' + (x0 + bw) + ',' + yTop + ' ' + (x0 + bw) + ',' + (yTop + r) + ' L' + (x0 + bw) + ',' + (yTop + hh) + ' Z' });
            } else {
              el = s('rect', { class: cls, x: x0, y: yTop, width: bw, height: hh });
            }
            el.style.fill = series[k].color;
            svg.appendChild(el);
            base += val;
          }
          if (base > maxVal) { maxVal = base; maxIdx = c; }
        }
        if (opts.wertMax && series.length === 1 && maxIdx >= 0 && maxVal > 0 && n > 1) {
          svg.appendChild(s('text', { class: 'wertlabel', x: xMid(maxIdx), y: Math.max(10, yPos(maxVal) - 5), 'text-anchor': 'middle', text: yFmt(maxVal) }));
        }
      } else {
        selKreuz = s('line', { class: 'fadenkreuz gewaehlt', y1: m.t, y2: m.t + ph, visibility: 'hidden' });
        selKreuzX = xMid;
        svg.appendChild(selKreuz);
        svg.appendChild(kreuz);
        series.forEach(function (se, k) {
          var d = '', fl = '', zuletzt = null, first = null, started = false;
          for (var j = 0; j < n; j++) {
            var v = se.values[j];
            if (v === null || v === undefined) { started = false; continue; }
            var px = xMid(j), py = yPos(Number(v));
            d += (started ? ' L' : ' M') + px.toFixed(1) + ',' + py.toFixed(1);
            started = true;
            if (first === null) first = px;
            zuletzt = { x: px, y: py };
          }
          if (opts.flaeche && series.length === 1 && zuletzt) {
            fl = d + ' L' + zuletzt.x.toFixed(1) + ',' + yPos(0) + ' L' + first.toFixed(1) + ',' + yPos(0) + ' Z';
            var f = s('path', { class: 'flaeche', d: fl });
            f.style.fill = se.color;
            svg.appendChild(f);
          }
          var p = s('path', { class: 'linie marke t' + ((k % 2) + 1), d: d.trim() });
          p.style.stroke = se.color;
          svg.appendChild(p);
          if (zuletzt) {
            var dot = s('circle', { class: 'punkt', cx: zuletzt.x, cy: zuletzt.y, r: 4 });
            dot.style.fill = se.color;
            svg.appendChild(dot);
          }
          var hover = s('circle', { class: 'punkt', r: 4, visibility: 'hidden' });
          hover.style.fill = se.color;
          svg.appendChild(hover);
          punkte.push(hover);
        });
      }

      function zeige(idx, ex, ey) {
        if (idx < 0 || idx >= n) return;
        cur = idx;
        if (kind === 'saeulen') { band.setAttribute('x', xMid(idx) - bandW / 2); band.setAttribute('visibility', 'visible'); }
        else {
          kreuz.setAttribute('x1', xMid(idx)); kreuz.setAttribute('x2', xMid(idx)); kreuz.setAttribute('visibility', 'visible');
          series.forEach(function (se, k) {
            var v = se.values[idx];
            if (v === null || v === undefined) { punkte[k].setAttribute('visibility', 'hidden'); return; }
            punkte[k].setAttribute('cx', xMid(idx)); punkte[k].setAttribute('cy', yPos(Number(v))); punkte[k].setAttribute('visibility', 'visible');
          });
        }
        var zeilen = series.map(function (se) { var v = se.values[idx]; return { farbe: se.color, name: se.name, wert: (v === null || v === undefined) ? '-' : yFmt(Number(v)) + (opts.einheit || '') }; });
        if (kind === 'saeulen' && series.length > 1) zeilen.push({ farbe: null, name: 'Summe', wert: yFmt(summe(idx)) });
        if (ex === undefined) { var r0 = svg.getBoundingClientRect(); ex = r0.left + xMid(idx); ey = r0.top + m.t + 10; }
        Tip.show(opts.xTitle ? opts.xTitle(labels[idx]) : String(labels[idx]), zeilen, ex, ey, opts.onKlick ? 'Klicken für die Daten dahinter' : detail ? 'Klicken für Einzelheiten' : null);
      }
      // Markierung setzen und den Aufrufer benachrichtigen
      function waehleWert(idx) {
        if (idx < 0 || idx >= n) return;
        sel = idx;
        markiere();
        if (opts.onKlick) opts.onKlick(idx);
        else if (detail) detail.zeige(detailSpec(idx));
      }
      function indexBei(e) {
        var r = svg.getBoundingClientRect();
        return Math.max(0, Math.min(n - 1, Math.floor((e.clientX - r.left - m.l) / slot)));
      }
      function verberge() {
        band.setAttribute('visibility', 'hidden'); kreuz.setAttribute('visibility', 'hidden');
        punkte.forEach(function (p) { p.setAttribute('visibility', 'hidden'); });
        Tip.hide();
      }

      var overlay = s('rect', { x: m.l, y: m.t, width: pw, height: ph, fill: 'transparent' });
      if (klickbar && n > 0) overlay.style.cursor = 'pointer';
      overlay.addEventListener('pointermove', function (e) { zeige(indexBei(e), e.clientX, e.clientY); });
      overlay.addEventListener('pointerleave', verberge);
      if (klickbar) overlay.addEventListener('click', function (e) { if (n > 0) waehleWert(indexBei(e)); });
      svg.addEventListener('blur', verberge);
      svg.addEventListener('focus', function () { zeige(cur >= 0 ? cur : n - 1); });
      svg.addEventListener('keydown', function (e) {
        if (e.key === 'ArrowLeft') { zeige(Math.max(0, (cur < 0 ? n : cur) - 1)); e.preventDefault(); }
        else if (e.key === 'ArrowRight') { zeige(Math.min(n - 1, cur + 1)); e.preventDefault(); }
        else if (e.key === 'Escape') verberge();
        else if ((e.key === 'Enter' || e.key === ' ') && klickbar && cur >= 0) { waehleWert(cur); e.preventDefault(); }
      });
      svg.appendChild(overlay);

      if (!hatWerte && !(kind === 'linie' && n > 0 && series.some(function (se) { return se.values.some(function (v) { return v !== null && v !== undefined; }); }))) {
        svg.appendChild(s('text', { x: m.l + pw / 2, y: m.t + ph / 2, 'text-anchor': 'middle', text: 'Keine Daten im Zeitraum', style: { fill: 'var(--muted)', fontSize: '13px' } }));
      }
      if (detail) wrap.insertBefore(svg, detail.el); else wrap.appendChild(svg);
      markiere();
    }

    draw();
    if (typeof ResizeObserver !== 'undefined') {
      var last = wrap.clientWidth;
      var ro = new ResizeObserver(function () {
        if (!wrap.isConnected) return;
        if (Math.abs(wrap.clientWidth - last) > 1) { last = wrap.clientWidth; draw(); }
      });
      ro.observe(wrap);
    }
    // Erste Zeichnung nach dem Einfuegen, falls die Breite vorher unbekannt war
    wrap.redraw = draw;
    // Markierung von aussen setzen (ohne onKlick auszuloesen), -1 entfernt sie
    wrap.waehle = function (idx) {
      sel = (typeof idx === 'number' && idx >= 0 && idx < n) ? idx : -1;
      markiere();
      if (sel < 0 && detail) detail.schliesse(true);
    };
    return wrap;
  }

  // ---------- Waagerechte Balken ----------
  // opts: zeilen[{name, sub, wert, text, href, farbe, details[[Name, Text]], aktionen[{text, href | onKlick}], spur (eigener Knoten statt des Balkens),
  //       tipp[{farbe, name, wert}]}], farbe, einheit, leer, anteil (false: keinen Anteil an der Summe zeigen), detail (false: nicht anklickbar)
  // Ein Klick auf eine Zeile (oder Enter auf dem Balken) zeigt darunter die Einzelheiten: Wert, Anteil an den gezeigten Werten, Rang,
  // Abstand zum hoechsten Wert und die Angaben der Zeile. Ein Link in der Zeile bleibt ein Link.
  function balken(opts) {
    var zeilen = opts.zeilen || [];
    if (zeilen.length === 0) return h('div', { class: 'leer', text: opts.leer || 'Keine Daten im Zeitraum.' });
    var max = 0, total = 0;
    zeilen.forEach(function (z) { if (z.wert > max) max = z.wert; total += Number(z.wert) || 0; });
    var werte = zeilen.map(function (z) { return Number(z.wert) || 0; });
    var einh = opts.einheit ? ' ' + opts.einheit : '';
    var box = h('div', { class: 'balken' });
    var rows = [], spuren = [];
    var gewaehlt = -1;
    var detail = opts.detail === false ? null : detailFeld(function () { markiere(-1); });
    function markiere(i) {
      gewaehlt = i;
      rows.forEach(function (r, k) { r.classList.toggle('gewaehlt', k === i); });
      spuren.forEach(function (sp, k) { sp.setAttribute('aria-pressed', k === i ? 'true' : 'false'); });
    }
    function spec(z, i) {
      var zl = [{ farbe: z.farbe || opts.farbe || 'var(--s1)', name: opts.einheit || 'Wert', wert: z.text || fmt(z.wert) }];
      var fakten = [];
      if (z.sub) fakten.push(['Angabe', z.sub]);
      if (opts.anteil !== false && total > 0 && zeilen.length > 1) fakten.push(['Anteil an den gezeigten Werten', fmt1(100 * werte[i] / total) + ' % von ' + fmt(total) + einh]);
      if (zeilen.length > 1) {
        var rang = rangVon(werte, i);
        fakten.push(['Rang', rang + ' von ' + zeilen.length + (rang === 1 ? ' (höchster Wert)' : '')]);
        if (rang > 1 && max > 0) fakten.push(['Abstand zum höchsten Wert', unterschied(werte[i], max, null, einh)]);
      }
      (z.details || []).forEach(function (d) { fakten.push(d); });
      var ak = (z.aktionen || []).slice();
      if (z.href) ak.unshift({ text: z.hrefText || 'Öffnen', href: z.href });
      return { titel: z.name, zeilen: zl, fakten: fakten, aktionen: ak };
    }
    function oeffne(i) {
      if (gewaehlt === i && detail.offen()) { detail.schliesse(); return; }
      markiere(i);
      detail.zeige(spec(zeilen[i], i));
    }
    zeilen.forEach(function (z, i) {
      var pct = max > 0 ? Math.max(0.5, (z.wert / max) * 100) : 0;
      var nameEl = z.href ? h('a', { href: z.href, text: z.name }) : h('span', { text: z.name });
      var name = h('div', { class: 'name', title: z.name }, nameEl, z.sub ? h('small', { text: z.sub }) : null);
      var inhalt = z.spur ? h('div', { style: { width: pct + '%' } }, z.spur) : h('div', { class: 'fuell', style: { width: pct + '%', background: z.farbe || opts.farbe || null } });
      var spur = h('div', { class: 'spur' }, inhalt);
      var wert = h('div', { class: 'wert', text: z.text || fmt(z.wert) });
      var row = h('div', { class: 'zeile' + (detail ? ' klickbar' : '') }, name, spur, wert);
      row.addEventListener('pointermove', function (e) {
        var zl = z.tipp || [{ farbe: z.farbe || opts.farbe || 'var(--s1)', name: opts.einheit || '', wert: z.text || fmt(z.wert) }];
        Tip.show(z.name + (z.sub ? ' - ' + z.sub : ''), zl, e.clientX, e.clientY, detail ? 'Klicken für Einzelheiten' : null);
      });
      row.addEventListener('pointerleave', function () { Tip.hide(); });
      if (detail) {
        // Die Zeile hat keine eigene Box (display: contents); per Tastatur bedient man den Balken, mit der Maus die ganze Zeile
        spur.setAttribute('tabindex', '0');
        spur.setAttribute('role', 'button');
        spur.setAttribute('aria-pressed', 'false');
        spur.setAttribute('aria-label', z.name + ': ' + (z.text || fmt(z.wert) + einh) + '. Einzelheiten anzeigen');
        row.addEventListener('click', function (e) {
          if (e.target && e.target.closest && e.target.closest('a')) return;       // ein Link bleibt ein Link
          oeffne(i);
        });
        spur.addEventListener('keydown', function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); oeffne(i); } });
      }
      rows.push(row);
      spuren.push(spur);
      box.appendChild(row);
    });
    if (!detail) return box;
    return h('div', { class: 'balken-feld' }, box, detail.el);
  }

  // ---------- Segmentbalken (ein Ganzes in Teilen) ----------
  // teile[{name, wert, farbe, details[[Name, Text]], aktionen[{text, href | onKlick}], laden: function () -> Knoten oder Promise<Knoten> (z. B. Liste)}]
  // Ein Klick auf ein Teil (oder auf seinen Eintrag in der Legende) zeigt darunter Anzahl und Anteil, dazu die Angaben des Teils.
  // opts: einheit, detail (false: nicht anklickbar), detailHost (Knoten, in dem das Detailfeld erscheint, z. B. wenn der Balken in einer schmalen Kachel steht)
  function segBalken(teile, opts) {
    opts = opts || {};
    var total = 0;
    teile.forEach(function (t) { total += t.wert; });
    var bar = h('div', { class: 'segbalken', role: 'group', 'aria-label': teile.map(function (t) { return t.name + ' ' + t.wert; }).join(', ') });
    var detail = opts.detail === false ? null : detailFeld(function () { markiere(-1); });
    var teilEls = [], legEls = [];
    var gewaehlt = -1, zaehler = 0;
    function markiere(i) {
      gewaehlt = i;
      teilEls.forEach(function (e) { e.el.classList.toggle('gewaehlt', e.i === i); e.el.setAttribute('aria-pressed', e.i === i ? 'true' : 'false'); });
      legEls.forEach(function (e) { e.el.classList.toggle('gewaehlt', e.i === i); e.el.setAttribute('aria-pressed', e.i === i ? 'true' : 'false'); });
    }
    function oeffne(i) {
      if (!detail) return;
      if (gewaehlt === i && detail.offen()) { detail.schliesse(); return; }
      var t = teile[i];
      markiere(i);
      var mein = ++zaehler;
      var anteil = total > 0 ? fmt1(100 * t.wert / total) + ' % von ' + fmt(total) : '';
      var spec = { titel: t.name, zeilen: [{ farbe: t.farbe, name: opts.einheit || 'Anzahl', wert: fmt(t.wert), anteil: anteil }], fakten: (t.details || []).slice(), aktionen: t.aktionen };
      if (t.laden) {
        spec.knoten = h('div', { class: 'chart-detail-laden muted', text: 'Lade ...' });
        detail.zeige(spec);
        var r = t.laden();
        Promise.resolve(r).then(function (k) {
          if (mein !== zaehler || !k) { if (mein === zaehler) { var l0 = detail.el.querySelector('.chart-detail-laden'); if (l0 && l0.parentNode) l0.parentNode.removeChild(l0); } return; }
          var l = detail.el.querySelector('.chart-detail-laden');
          if (l && l.parentNode) l.parentNode.replaceChild(k, l);
        }).catch(function () {
          if (mein !== zaehler) return;
          var l = detail.el.querySelector('.chart-detail-laden');
          if (l) l.textContent = 'Die Liste konnte nicht geladen werden.';
        });
      } else detail.zeige(spec);
    }
    function bedienbar(el, i, beschriftung) {
      if (!detail) return;
      el.setAttribute('tabindex', '0');
      el.setAttribute('role', 'button');
      el.setAttribute('aria-pressed', 'false');
      el.setAttribute('aria-label', beschriftung);
      el.addEventListener('click', function () { oeffne(i); });
      el.addEventListener('keydown', function (e) { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); oeffne(i); } });
    }
    teile.forEach(function (t, i) {
      if (t.wert <= 0 || total <= 0) return;
      var d = h('div', { class: 'seg' + (detail ? ' klickbar' : ''), style: { flex: String(t.wert), background: t.farbe } });
      d.addEventListener('pointermove', function (e) { Tip.show(t.name, [{ farbe: t.farbe, name: Math.round(100 * t.wert / total) + ' %', wert: fmt(t.wert) }], e.clientX, e.clientY, detail ? 'Klicken für Einzelheiten' : null); });
      d.addEventListener('pointerleave', function () { Tip.hide(); });
      bedienbar(d, i, t.name + ': ' + fmt(t.wert) + ' (' + Math.round(100 * t.wert / total) + ' %). Einzelheiten anzeigen');
      teilEls.push({ el: d, i: i });
      bar.appendChild(d);
    });
    var leg = h('div', { class: 'legende', style: { marginTop: '8px', marginBottom: 0 } });
    teile.forEach(function (t, i) {
      var e = h('span', { class: detail && t.wert > 0 ? 'klickbar' : '' }, h('i', { style: { background: t.farbe } }), t.name + ' ' + fmt(t.wert));
      if (detail && t.wert > 0 && total > 0) {
        e.addEventListener('click', function () { oeffne(i); });
        e.setAttribute('tabindex', '0'); e.setAttribute('role', 'button'); e.setAttribute('aria-pressed', 'false');
        e.addEventListener('keydown', function (ev) { if (ev.key === 'Enter' || ev.key === ' ') { ev.preventDefault(); oeffne(i); } });
        legEls.push({ el: e, i: i });
      }
      leg.appendChild(e);
    });
    if (detail && opts.detailHost) opts.detailHost.appendChild(detail.el);
    return h('div', { class: 'balken-feld' }, bar, leg, detail && !opts.detailHost ? detail.el : null);
  }

  function tonerFarbe(name) {
    var n = String(name || '').toLowerCase();
    if (/cyan|blau/.test(n)) return 'var(--s1)';
    if (/magenta|rot/.test(n)) return 'var(--s5)';
    if (/gelb|yellow/.test(n)) return 'var(--s4)';
    if (/schwarz|black/.test(n)) return 'var(--toner-k)';
    return 'var(--ink2)';
  }
  function schwereFarbe(prozent, schwellen) {
    if (prozent === null || prozent === undefined) return 'var(--muted)';
    if (prozent <= schwellen.kritisch) return 'var(--crit)';
    if (prozent <= schwellen.warn) return 'var(--warn)';
    return null;
  }
  // prozent 0..100, farbe: Farbe der Fuellung (Toner), schwellen: {warn, kritisch}
  function fuellstand(prozent, farbe, schwellen) {
    var p = (prozent === null || prozent === undefined) ? null : Math.max(0, Math.min(100, prozent));
    var f = (schwellen && schwereFarbe(p, schwellen)) || farbe || 'var(--s1)';
    var fuell = h('div', { class: 'fuell', style: { width: (p === null ? 0 : p) + '%', background: f } });
    return h('div', { class: 'fuellstand' }, h('div', { class: 'spur' }, fuell), h('span', { class: 'zahl', text: p === null ? '-' : p + ' %' }));
  }

  global.DSC = {
    h: h, s: s, append: append, fmt: fmt, fmt1: fmt1, Tip: Tip, keyLabels: keyLabels, fmtTag: fmtTag, fmtTagLang: fmtTagLang, parseKey: parseKey,
    zeitChart: zeitChart,
    detailFeld: detailFeld,
    rangVon: rangVon,
    unterschied: unterschied, balken: balken, segBalken: segBalken, fuellstand: fuellstand, tonerFarbe: tonerFarbe, schwereFarbe: schwereFarbe, legende: legende
  };
})(window);
