/* Squarified treemap layout (Bruls, Huizing & van Wijk).
   Input items must already be sorted largest-first; the first (largest)
   item is placed at the top-left, and tile area is proportional to weight.
   Pure function, no DOM, so it can be unit-tested with node. */
(function (global) {
  'use strict';

  function worst(sum, max, min, side) {
    if (side <= 0 || sum <= 0 || min <= 0 || !isFinite(sum)) return Infinity;
    var s2 = side * side, sum2 = sum * sum;
    return Math.max(s2 * max / sum2, sum2 / (s2 * min));
  }

  /* items: [{weight: >0, ...}] sorted descending.
     Returns [{item, x, y, w, h}] covering the rect exactly. */
  function layout(items, x, y, w, h) {
    var out = [];
    var list = items.filter(function (it) { return it && isFinite(it.weight) && it.weight > 0; });
    if (!list.length || !isFinite(w) || !isFinite(h) || w <= 0 || h <= 0) return out;

    var total = list.reduce(function (s, it) { return s + it.weight; }, 0);
    var scale = (w * h) / total;
    var scaled = list.map(function (it) {
      return { item: it, weight: it.weight * scale };
    });

    var rx = x, ry = y, rw = w, rh = h;
    var row = [], rowSum = 0, rowMax = 0, rowMin = Infinity;

    function layoutRow() {
      if (!row.length) return;
      var sum = rowSum;
      if (sum <= 0 || rw <= 0 || rh <= 0) { row = []; rowSum = 0; rowMax = 0; rowMin = Infinity; return; }
      if (rw >= rh) {
        // Vertical strip on the left, items stacked top (largest) to bottom.
        var stripW = sum / rh;
        var cy = ry;
        row.forEach(function (it) {
          var ih = it.weight / stripW;
          out.push({ item: it.item, x: rx, y: cy, w: stripW, h: ih });
          cy += ih;
        });
        rx += stripW; rw = Math.max(0, rw - stripW);
      } else {
        // Horizontal strip on top, items left (largest) to right.
        var stripH = sum / rw;
        var cx = rx;
        row.forEach(function (it) {
          var iw = it.weight / stripH;
          out.push({ item: it.item, x: cx, y: ry, w: iw, h: stripH });
          cx += iw;
        });
        ry += stripH; rh = Math.max(0, rh - stripH);
      }
      row = []; rowSum = 0; rowMax = 0; rowMin = Infinity;
    }
    function pushRow(it) {
      row.push(it); rowSum += it.weight;
      if (it.weight > rowMax) rowMax = it.weight;
      if (it.weight < rowMin) rowMin = it.weight;
    }

    for (var i = 0; i < scaled.length; i++) {
      var side = Math.min(rw, rh), wt = scaled[i].weight;
      if (!row.length ||
          worst(rowSum, rowMax, rowMin, side) >=
          worst(rowSum + wt, Math.max(rowMax, wt), Math.min(rowMin, wt), side)) {
        pushRow(scaled[i]);
      } else {
        layoutRow();
        pushRow(scaled[i]);
      }
    }
    layoutRow();
    return out;
  }

  var api = { layout: layout };
  global.OMATreemap = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})(typeof window !== 'undefined' ? window : globalThis);
