/* Squarified treemap layout (Bruls, Huizing & van Wijk).
   Input items must already be sorted largest-first; the first (largest)
   item is placed at the top-left, and tile area is proportional to weight.
   Pure function, no DOM, so it can be unit-tested with node. */
(function (global) {
  'use strict';

  function worst(row, side) {
    if (!row.length || side <= 0) return Infinity;
    var sum = 0, max = 0, min = Infinity;
    for (var i = 0; i < row.length; i++) {
      sum += row[i].weight;
      if (row[i].weight > max) max = row[i].weight;
      if (row[i].weight < min) min = row[i].weight;
    }
    if (sum <= 0 || min <= 0) return Infinity;
    var s2 = side * side, sum2 = sum * sum;
    return Math.max(s2 * max / sum2, sum2 / (s2 * min));
  }

  /* items: [{weight: >0, ...}] sorted descending.
     Returns [{item, x, y, w, h}] covering the rect exactly. */
  function layout(items, x, y, w, h) {
    var out = [];
    var list = items.filter(function (it) { return it.weight > 0; });
    if (!list.length || w <= 0 || h <= 0) return out;

    var total = list.reduce(function (s, it) { return s + it.weight; }, 0);
    var scale = (w * h) / total;
    var scaled = list.map(function (it) {
      return { item: it, weight: it.weight * scale };
    });

    var rx = x, ry = y, rw = w, rh = h;
    var row = [];

    function layoutRow() {
      if (!row.length) return;
      var sum = row.reduce(function (s, it) { return s + it.weight; }, 0);
      if (rw >= rh) {
        // Vertical strip on the left, items stacked top (largest) to bottom.
        var stripW = sum / rh;
        var cy = ry;
        row.forEach(function (it) {
          var ih = it.weight / stripW;
          out.push({ item: it.item, x: rx, y: cy, w: stripW, h: ih });
          cy += ih;
        });
        rx += stripW; rw -= stripW;
      } else {
        // Horizontal strip on top, items left (largest) to right.
        var stripH = sum / rw;
        var cx = rx;
        row.forEach(function (it) {
          var iw = it.weight / stripH;
          out.push({ item: it.item, x: cx, y: ry, w: iw, h: stripH });
          cx += iw;
        });
        ry += stripH; rh -= stripH;
      }
      row = [];
    }

    for (var i = 0; i < scaled.length; i++) {
      var side = Math.min(rw, rh);
      if (!row.length || worst(row, side) >= worst(row.concat([scaled[i]]), side)) {
        row.push(scaled[i]);
      } else {
        layoutRow();
        row = [scaled[i]];
      }
    }
    layoutRow();
    return out;
  }

  var api = { layout: layout };
  global.OMA-Treemap = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})(typeof window !== 'undefined' ? window : globalThis);
