// Recipe Box web viewer: check things off, keep the screen on, view photos.
// Everything here is optional: the pages work without it.
(function () {
  'use strict';

  // ---- Check off ingredients, steps and list items (remembered on this device) ----
  var store = {
    get: function (k) { try { return JSON.parse(localStorage.getItem(k)); } catch (e) { return null; } },
    set: function (k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch (e) { } }
  };
  function checkable(container, items, storeKey, keyOf, maxAgeHours) {
    if (!container) return;
    var saved = store.get(storeKey);
    // A recipe's checkmarks are for one cooking session: forget them after a while.
    if (saved && maxAgeHours && Date.now() - (saved.t || 0) > maxAgeHours * 3600e3) saved = null;
    var done = (saved && saved.done) || {};
    items.forEach(function (el, i) {
      var k = keyOf(el, i);
      if (done[k]) el.classList.add('done');
      function toggle(e) {
        if (e.target.closest('a')) return; // let photo links work
        el.classList.toggle('done');
        if (el.classList.contains('done')) done[k] = 1; else delete done[k];
        store.set(storeKey, { t: Date.now(), done: done });
      }
      el.addEventListener('click', toggle);
      el.addEventListener('keydown', function (e) { if (e.key === ' ' || e.key === 'Enter') { e.preventDefault(); toggle(e); } });
    });
    return function clear() {
      done = {};
      store.set(storeKey, { t: Date.now(), done: done });
      items.forEach(function (el) { el.classList.remove('done'); });
    };
  }

  var recipe = document.querySelector('[data-recipe]');
  if (recipe) {
    var id = recipe.getAttribute('data-recipe');
    var lines = Array.prototype.slice.call(recipe.querySelectorAll('.ingredients li, .steps li > p'));
    checkable(recipe, lines, 'rb-recipe-' + id, function (el, i) { return i; }, 12);
  }
  var list = document.querySelector('[data-list]');
  if (list) {
    var rows = Array.prototype.slice.call(list.querySelectorAll('.checklist li'));
    var clear = checkable(list, rows, 'rb-list-' + list.getAttribute('data-list'), function (el) { return el.getAttribute('data-key'); });
    var btn = list.querySelector('.uncheck');
    if (btn && clear) btn.addEventListener('click', clear);
  }

  // ---- Keep the screen on while cooking (where the browser supports it) ----
  var awake = document.querySelector('.awake');
  if (awake && 'wakeLock' in navigator) {
    awake.hidden = false;
    var lock = null, wanted = false;
    function request() {
      navigator.wakeLock.request('screen').then(function (l) {
        lock = l;
        awake.setAttribute('aria-pressed', 'true');
        l.addEventListener('release', function () { if (!wanted) awake.setAttribute('aria-pressed', 'false'); });
      }).catch(function () { wanted = false; awake.setAttribute('aria-pressed', 'false'); });
    }
    awake.addEventListener('click', function () {
      wanted = !wanted;
      if (wanted) request();
      else { if (lock) lock.release(); lock = null; awake.setAttribute('aria-pressed', 'false'); }
    });
    // The lock is dropped when the tab is hidden; take it again on return.
    document.addEventListener('visibilitychange', function () { if (wanted && document.visibilityState === 'visible') request(); });
  }

  // ---- Photos full size ----
  var box = document.querySelector('.lightbox');
  if (box && box.showModal) {
    var img = box.querySelector('img');
    document.addEventListener('click', function (e) {
      var a = e.target.closest('a.zoom');
      if (!a) return;
      e.preventDefault();
      img.src = a.getAttribute('href');
      box.showModal();
    });
    box.addEventListener('click', function () { box.close(); });
  }
})();
