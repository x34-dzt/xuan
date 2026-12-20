'use strict';

// Shared by the homepage and the overlay proposal: helpers, navigation, arriving sections and the demo stage.

const $ = (selector, root = document) => root.querySelector(selector);
const $$ = (selector, root = document) => [...root.querySelectorAll(selector)];
const reduced = matchMedia('(prefers-reduced-motion: reduce)');
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const clamp = (value, low, high) => Math.min(high, Math.max(low, value));
const EASE = 'cubic-bezier(.22,1,.36,1)';

// ---- navigation: takes the tone of whichever section sits under it ----
const nav = $('.nav');
const menu = $('.menu');
const toned = $$('main [data-tone]');
let navQueued = false;

function syncNav() {
  navQueued = false;
  const probe = nav.offsetHeight / 2;
  let tone = 'dark';
  for (const section of toned) {
    const box = section.getBoundingClientRect();
    if (box.top <= probe && box.bottom > probe) tone = section.dataset.tone;
  }
  nav.dataset.tone = tone;
  nav.classList.toggle('scrolled', scrollY > 8);
}

function closeMenu() {
  nav.classList.remove('open');
  menu.setAttribute('aria-expanded', false);
}

addEventListener('scroll', () => {
  if (navQueued) return;
  navQueued = true;
  requestAnimationFrame(syncNav);
}, {passive: true});
addEventListener('resize', syncNav);
menu.onclick = () => menu.setAttribute('aria-expanded', nav.classList.toggle('open'));
$('#menu').onclick = event => event.target.closest('a') && closeMenu();
addEventListener('keydown', event => event.key === 'Escape' && closeMenu());
syncNav();

// The hero sticks while the page slides over it, but only when all of it fits on screen.
const hero = $('.hero');
const fitHero = () => hero.classList.toggle('tall', hero.offsetHeight > innerHeight + 1);
new ResizeObserver(fitHero).observe(hero);
addEventListener('resize', fitHero);

// ---- arriving sections ----
function whenSeen(element, callback, margin = '0px 0px -12% 0px') {
  const observer = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    observer.disconnect();
    callback();
  }, {rootMargin: margin});
  observer.observe(element);
}
$$('[data-reveal]').forEach(element => whenSeen(element, () => element.classList.add('in')));

// ---- demo stage: the overlay floats on the stage and plays a sample dialogue ----
// Every frame marked data-demo plays in step. The one on the stage reports back and can be moved.
const desk = $('.desk');
const float = $('#float');
const lead = $('iframe', float);
const demos = $$('iframe[data-demo]');
const play = $('#play');
const restore = $('#restore');
const layout = $('#layout');
const direction = $('#direction');
const appearance = $('#appearance');
const tiles = $$('.tile');
let playing = false;
let reverse = false;
let offset = {x: 0, y: 0};
let again;

function command(action) {
  if (restore) restore.hidden = true;
  for (const frame of demos) frame.contentWindow.postMessage({command: action, reverse}, '*');
}

function choose(group, button) {
  const options = $$('button', group);
  options.forEach(option => option.setAttribute('aria-pressed', option === button));
  group.dataset.on = options.indexOf(button);
}

function settle() {
  offset = {x: 0, y: 0};
  float.classList.remove('dragging');
  float.style.removeProperty('--dx');
  float.style.removeProperty('--dy');
}

addEventListener('message', event => {
  const status = event.data?.preview;
  if (!status || event.source !== lead.contentWindow) return;
  document.dispatchEvent(new CustomEvent('demo', {detail: event.data}));
  if (status === 'phase') {
    for (const tile of tiles) {
      tile.classList.toggle('speaking', event.data.phase === 'speaking' && +tile.dataset.speaker === event.data.speaker);
    }
  } else if (status === 'mode') {
    // The window changes shape, so it goes back to its place for that shape.
    float.dataset.mode = event.data.mode;
    choose(layout, $(`[data-mode=${event.data.mode}]`, layout));
    settle();
  } else if (status === 'theme') {
    if (appearance) choose(appearance, $(`[data-theme=${event.data.theme}]`, appearance));
  } else if (status === 'drag') {
    const box = float.getBoundingClientRect();
    const bounds = desk.getBoundingClientRect();
    offset.x += clamp(event.data.dx, bounds.left - box.left + 8, bounds.right - box.right - 8);
    offset.y += clamp(event.data.dy, bounds.top - box.top + 8, bounds.bottom - box.bottom - 8);
    float.classList.add('dragging');
    float.style.setProperty('--dx', offset.x + 'px');
    float.style.setProperty('--dy', offset.y + 'px');
  } else {
    playing = status === 'playing';
    const noun = play.dataset.noun ?? '';
    $('span', play).textContent = (playing ? 'Pause' : status === 'paused' ? 'Resume' : 'Play') + noun;
    $('use', play).setAttribute('href', playing ? '#i-pause' : '#i-play');
    if (restore) restore.hidden = status !== 'closed';
    // The demo runs on a loop: when the dialogue ends it starts again. Only Pause or closing the window stops it.
    clearTimeout(again);
    if (status === 'ended') again = setTimeout(() => command('replay'), 2400);
    if (!playing) tiles.forEach(tile => tile.classList.remove('speaking'));
  }
});
addEventListener('pointerup', () => float.classList.remove('dragging'));
lead.addEventListener('pointerleave', () => float.classList.remove('dragging'));
addEventListener('resize', settle);

play.onclick = () => {
  command(playing ? 'pause' : 'start');
  if (!playing && float.getBoundingClientRect().bottom > innerHeight) float.scrollIntoView({block: 'center'});
};
const replayButton = $('#replay');
if (replayButton) replayButton.onclick = () => command('replay');
if (restore) restore.onclick = () => command('start');
layout.onclick = event => {
  const button = event.target.closest('button');
  if (button) lead.contentWindow.postMessage({command: 'mode', mode: button.dataset.mode}, '*');
};
direction.onclick = event => {
  const button = event.target.closest('button');
  if (!button || (button.dataset.reverse === '1') === reverse) return;
  reverse = !reverse;
  choose(direction, button);
  command('reverse');
  document.dispatchEvent(new CustomEvent('direction', {detail: reverse}));
};

if (appearance) {
  appearance.onclick = event => {
    const button = event.target.closest('button');
    if (!button) return;
    choose(appearance, button);
    for (const frame of $$('iframe[data-themed]')) frame.contentWindow.postMessage({command: 'theme', theme: button.dataset.theme}, '*');
  };
}

// Start playing after the entrance.
addEventListener('load', () => {
  if (reduced.matches) return;
  setTimeout(() => {
    if (!playing) command('start');
  }, 1700);
});
