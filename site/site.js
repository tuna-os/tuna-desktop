// Tuna Desktop parity site; built by scripts/tuna-site.
// Everything here is progressive: without it the page shows first frames,
// side-by-side images and static charts. Motion starts only when the reader
// has not asked for reduced motion.
(function () {
  "use strict";
  var reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  // Before/after sliders.
  document.querySelectorAll(".compare").forEach(function (box) {
    var input = box.querySelector("input");
    input.addEventListener("input", function () {
      box.style.setProperty("--pos", input.value + "%");
    });
  });

  // Hero: both sides step through the same frame index together.
  var flip = document.querySelector(".flipbook");
  var flipButton = document.querySelector(".flip-toggle");
  if (flip && flipButton) {
    var imgs = Array.prototype.slice.call(flip.querySelectorAll("img[data-frames]"));
    var lists = imgs.map(function (img) { return JSON.parse(img.dataset.frames); });
    var labels = imgs.map(function (img) { return img.alt.replace(/, frame \d+ of \d+$/, ""); });
    var count = Math.min.apply(null, lists.map(function (l) { return l.length; }));
    var index = 0;
    var timer = null;
    lists.forEach(function (list) { list.forEach(function (src) { new Image().src = src; }); });
    var show = function (i) {
      imgs.forEach(function (img, k) {
        img.src = lists[k][i];
        img.alt = labels[k] + ", frame " + (i + 1) + " of " + count;
      });
    };
    var play = function (on) {
      clearInterval(timer);
      timer = on ? setInterval(function () { index = (index + 1) % count; show(index); }, 1600) : null;
      flipButton.setAttribute("aria-pressed", on ? "true" : "false");
      flipButton.textContent = on ? "Pause" : "Play";
    };
    flipButton.addEventListener("click", function () { play(timer === null); });
    if (!reduced) play(true);
  }

  // Videos: muted autoplay without a reduced-motion preference, and only
  // while on screen, so the page never plays several clips nobody sees.
  var videos = document.querySelectorAll("video[data-autoplay]");
  var start = function (video) {
    var p = video.play();
    if (p && p.catch) p.catch(function () {});
  };
  if (!reduced && videos.length) {
    if ("IntersectionObserver" in window) {
      var seen = new IntersectionObserver(function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting) start(entry.target);
          else entry.target.pause();
        });
      }, { threshold: 0.4 });
      videos.forEach(function (video) { seen.observe(video); });
    } else {
      videos.forEach(start);
    }
  }

  // Motion replays: measured rect/opacity samples, interpolated, slowed 6x.
  var SLOW = 6;
  var lerp = function (a, b, f) { return a + (b - a) * f; };
  var at = function (samples, t, rectIdx, opIdx) {
    var i = 1;
    while (i < samples.length - 1 && samples[i][0] < t) i++;
    var a = samples[i - 1], b = samples[i];
    var f = b[0] === a[0] ? 1 : Math.max(0, Math.min(1, (t - a[0]) / (b[0] - a[0])));
    var rect = [0, 1, 2, 3].map(function (k) { return lerp(a[rectIdx][k], b[rectIdx][k], f); });
    var op = a[opIdx] === null || b[opIdx] === null ? 1 : lerp(a[opIdx], b[opIdx], f);
    return { rect: rect, op: op };
  };
  document.querySelectorAll(".replay").forEach(function (box) {
    var samples = JSON.parse(box.dataset.samples);
    var wins = [{ el: box.querySelector(".win.gnome"), x: 2, rect: 1, op: 2 },
                { el: box.querySelector(".win.tuna"), x: 114, rect: 3, op: 4 }];
    var end = samples[samples.length - 1][0];
    var draw = function (t) {
      wins.forEach(function (w) {
        var s = at(samples, t, w.rect, w.op);
        w.el.setAttribute("x", (w.x + s.rect[0] * 104).toFixed(2));
        w.el.setAttribute("y", (2 + s.rect[1] * 66).toFixed(2));
        w.el.setAttribute("width", Math.max(0, s.rect[2] * 104).toFixed(2));
        w.el.setAttribute("height", Math.max(0, s.rect[3] * 66).toFixed(2));
        w.el.setAttribute("opacity", Math.max(0, Math.min(1, s.op)).toFixed(3));
      });
    };
    var button = box.querySelector(".replay-toggle");
    var frame = null, start = 0;
    var tick = function (now) {
      var t = ((now - start) / SLOW) % (end + 400 / SLOW);
      draw(Math.min(t, end));
      frame = requestAnimationFrame(tick);
    };
    var play = function (on) {
      if (frame) cancelAnimationFrame(frame);
      frame = null;
      if (on) { start = performance.now(); frame = requestAnimationFrame(tick); }
      else draw(samples[Math.floor(samples.length / 2)][0]);
      button.setAttribute("aria-pressed", on ? "true" : "false");
      button.textContent = on ? "Pause" : "Replay";
    };
    button.addEventListener("click", function () { play(frame === null); });
    play(!reduced);
  });
})();
