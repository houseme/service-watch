const menu = document.querySelector('#menu');
const navigation = document.querySelector('#navigation');
const language = document.querySelector('#language');
const languages = document.querySelector('#languages');
const languageKey = 'service-watch-language';

function closeMenus() {
  menu.setAttribute('aria-expanded', 'false');
  language.setAttribute('aria-expanded', 'false');
  languages.hidden = true;
}

for (const trigger of [menu, language]) {
  trigger.addEventListener('click', () => {
    const open = trigger.getAttribute('aria-expanded') === 'false';
    closeMenus();
    trigger.setAttribute('aria-expanded', String(open));
    languages.hidden = trigger !== language || !open;
    if (open && trigger === menu) navigation.querySelector('a').focus({ preventScroll: true });
  });
}

document.addEventListener('click', event => {
  if (!event.target.closest('.language, #menu')) closeMenus();
});
document.addEventListener('keydown', event => {
  if (event.key !== 'Escape') return;
  if (!languages.hidden) language.focus();
  else if (menu.getAttribute('aria-expanded') === 'true') menu.focus();
  closeMenus();
});
document.addEventListener('focusin', event => {
  if (!event.target.closest('.language')) {
    language.setAttribute('aria-expanded', 'false');
    languages.hidden = true;
  }
  if (!event.target.closest('#navigation, #menu')) menu.setAttribute('aria-expanded', 'false');
});
const mobile = matchMedia('(max-width: 1023px)');
mobile.addEventListener('change', () => {
  if (!mobile.matches) closeMenus();
});

function setLanguage(locale) {
  const chinese = locale === 'zh-CN';
  document.documentElement.lang = locale;
  for (const el of document.querySelectorAll('[data-zh]')) {
    const property = el.tagName === 'META' ? 'content' : 'textContent';
    el.dataset.en ??= el[property];
    el[property] = chinese ? el.dataset.zh : el.dataset.en;
  }
  for (const el of document.querySelectorAll('[data-zh-label]')) {
    el.dataset.enLabel ??= el.getAttribute('aria-label');
    el.setAttribute('aria-label', chinese ? el.dataset.zhLabel : el.dataset.enLabel);
  }
  for (const option of languages.children) {
    option.setAttribute('aria-pressed', String(option.lang === locale));
  }
}

try {
  if (localStorage.getItem(languageKey) === 'zh-CN') setLanguage('zh-CN');
} catch { /* Storage may be unavailable for local files. */ }

for (const option of languages.children) {
  option.addEventListener('click', () => {
    setLanguage(option.lang);
    try { localStorage.setItem(languageKey, option.lang); } catch { /* Use this page only. */ }
    closeMenus();
    language.focus();
  });
}

// The incident is a local illustration. It never contacts an agent.
const policies = document.querySelector('.policies');
function showPolicy() {
  const selected = policies.querySelector(':checked').value;
  for (const event of document.querySelectorAll('[data-policy]')) {
    event.hidden = event.dataset.policy !== selected;
  }
}

policies.addEventListener('change', showPolicy);
showPolicy();

const tablist = document.querySelector('[role="tablist"]');
const tabs = [...tablist.children];
const feedback = document.querySelector('#feedback');
let feedbackTimer;

function showCommands(selected) {
  feedback.textContent = '';
  for (const tab of tabs) {
    const active = tab === selected;
    tab.tabIndex = active ? 0 : -1;
    tab.setAttribute('aria-selected', String(active));
    document.getElementById(tab.getAttribute('aria-controls')).hidden = !active;
  }
}

for (const tab of tabs) {
  tab.addEventListener('click', () => showCommands(tab));
}
tablist.addEventListener('keydown', event => {
  const index = tabs.indexOf(event.target);
  const next = {
    ArrowLeft: (index + tabs.length - 1) % tabs.length,
    ArrowRight: (index + 1) % tabs.length,
    Home: 0,
    End: tabs.length - 1,
  }[event.key];
  if (next === undefined) return;
  event.preventDefault();
  tabs[next].focus();
  showCommands(tabs[next]);
});

document.querySelector('#copy').addEventListener('click', async () => {
  const code = document.querySelector('[role="tabpanel"]:not([hidden]) code');
  const chinese = document.documentElement.lang === 'zh-CN';
  clearTimeout(feedbackTimer);
  try {
    await navigator.clipboard.writeText(code.textContent);
    feedback.textContent = chinese ? '已复制' : 'Copied!';
  } catch {
    // Selection still works in browsers that deny clipboard access.
    window.getSelection().selectAllChildren(code);
    feedback.textContent = chinese ? '已选中，请手动复制' : 'Selected. Copy manually.';
  }
  feedbackTimer = setTimeout(() => { feedback.textContent = ''; }, 2600);
});
