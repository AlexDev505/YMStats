import { formatRange, modes } from './dates.js';
import { periodPicker } from './picker.js';

const { core: { Channel, invoke }, window: { getCurrentWindow } } = globalThis.__TAURI__;
const byId = id => document.getElementById(id);
const report = byId('report');
const stage = byId('report-stage');
const message = byId('stage-message');
const save = byId('export');
const updateButton = byId('update');
const updateStatus = byId('update-status');
const importArchiveButton = byId('import');
const connectButton = byId('connect');
const account = byId('account-dialog');
const token = byId('token');
const accountStatus = byId('account-state');
const accountDevice = byId('account-device');
const accountCode = byId('account-code');
const yandexLogin = byId('account-yandex');
const accountCancel = byId('account-cancel');
const accountSubmit = byId('account-submit');

const model = {
  today: null,
  authOnly: false,
  archive: { exists: false, years: [] },
  period: { kind: 'rolling' },
  theme: 'prism',
  themes: [],
};
let lastId = 0;
let visibleId = null;
let reportSeed = null;
let pendingRender = null;
let rendering = false;
let saving = false;
let updateVersion = null;
let rememberingTheme = false;
let readingThemes = false;
let archiveRevision = 0;
let accountOperation = null;

const picker = periodPicker(byId('picker'), model, selectPeriod, selectTheme);

function showText(element, text = '') {
  element.textContent = text;
  element.hidden = !text;
}

function showMessage(title, detail = '') {
  showText(byId('message-title'), title);
  showText(byId('message-detail'), detail);
  message.hidden = false;
}

function updateArchive(archive) {
  model.archive = archive;
  archiveRevision += 1;
  picker.refresh('year');
}

function showTheme() {
  const activeTheme = model.themes.find(theme => theme.id === model.theme);
  byId('theme-name').textContent = activeTheme?.title ?? model.theme;
  byId('theme-button').title = `Тема · ${activeTheme?.title ?? model.theme}`;
}

function showArchive(text, state = '') {
  const status = byId('archive-state');
  showText(status, text);
  status.dataset.state = state;
}

function updateSave() {
  save.disabled = visibleId === null || saving || report.getAttribute('aria-busy') === 'true';
}

function selectPeriod(period) {
  model.period = period;
  reportSeed = null;
  requestReport();
}

function selectTheme(theme) {
  if (theme === model.theme) return;
  model.theme = theme;
  showTheme();
  reportSeed = null;
  rememberingTheme = true;
  requestReport();
}

function displayFrame(html, id) {
  const frame = document.createElement('iframe');
  frame.className = 'report-frame';
  frame.setAttribute('sandbox', '');
  frame.referrerPolicy = 'no-referrer';
  frame.title = 'Музыкальный постер';
  frame.hidden = true;
  frame.addEventListener('load', () => {
    if (id !== lastId || !frame.isConnected) return;
    stage.querySelector('iframe:not([hidden])')?.remove();
    message.hidden = true;
    frame.hidden = false;
    report.setAttribute('aria-busy', 'false');
    visibleId = id;
    updateSave();
  }, { once: true });
  frame.srcdoc = html;
  stage.append(frame);
}

function requestReport(inBackground = false) {
  const keepVisible = inBackground && visibleId !== null;
  pendingRender = { id: ++lastId, period: model.period, theme: model.theme, seed: reportSeed, keepVisible };
  stage.querySelector('iframe[hidden]')?.remove();
  if (!keepVisible) {
    visibleId = null;
    byId('period-title').textContent = modes[model.period.kind];
    byId('date-range').textContent = '';
    for (const button of document.querySelectorAll('button[data-mode]')) {
      if (button.dataset.mode === model.period.kind) button.setAttribute('aria-current', 'true');
      else button.removeAttribute('aria-current');
    }
    stage.querySelector('iframe')?.remove();
    showText(byId('theme-warning'));
    showText(byId('import-status'));
    showText(byId('export-status'));
    showMessage('Загружаем отчёт…');
  }
  report.setAttribute('aria-busy', 'true');
  updateSave();
  if (!rendering) void renderReports();
}

async function renderReports() {
  rendering = true;
  while (pendingRender) {
    const { keepVisible, ...request } = pendingRender;
    pendingRender = null;
    request.rememberTheme = rememberingTheme;
    rememberingTheme = false;
    try {
      const result = await invoke('render_report', { request });
      if (request.id !== lastId) continue;
      byId('date-range').textContent = formatRange(result.first, result.last);
      showText(byId('theme-warning'), result.warning);
      reportSeed = result.seed;
      if (result.html) {
        displayFrame(result.html, request.id);
      } else {
        stage.querySelector('iframe')?.remove();
        visibleId = null;
        report.setAttribute('aria-busy', 'false');
        updateSave();
        const detail = model.archive.exists ? '' : 'Импортируйте архив в боковом меню или подключите Яндекс Музыку.';
        showMessage('За этот период данных нет.', detail);
      }
    } catch (error) {
      if (request.id !== lastId) continue;
      report.setAttribute('aria-busy', 'false');
      updateSave();
      if (keepVisible) showText(byId('theme-warning'), String(error));
      else showMessage('Не удалось открыть отчёт', String(error));
    }
  }
  rendering = false;
}

async function reloadThemes(watch = false) {
  if (readingThemes) return;
  readingThemes = true;
  try {
    const previous = model.themes;
    const activeBefore = previous.find(theme => theme.id === model.theme);
    model.themes = await invoke('theme_inventory');
    const activeAfter = model.themes.find(theme => theme.id === model.theme);
    showTheme();
    if (previous.length !== model.themes.length || previous.some((theme, index) => {
      const newer = model.themes[index];
      return theme.id !== newer.id || theme.title !== newer.title;
    })) picker.refresh('theme');
    if (watch && activeBefore?.revision !== activeAfter?.revision) requestReport();
  } catch (error) {
    if (!watch) showText(byId('theme-warning'), String(error));
  } finally {
    readingThemes = false;
  }
}

async function refreshArchive() {
  showArchive('Обновляем архив…', 'working');
  try {
    const revision = archiveRevision;
    const result = await invoke('refresh_archive');
    const alreadyExists = model.archive.exists;
    const currentArchive = revision === archiveRevision;
    if (currentArchive) updateArchive(result.archive);
    connectButton.hidden = !result.needsToken;
    showArchive(model.archive.error, model.archive.error ? 'error' : '');
    if (currentArchive && model.archive.exists && (result.changed || !alreadyExists)) {
      requestReport(true);
    }
    if (result.needsToken && !model.archive.exists && !account.open && !importArchiveButton.disabled) account.showModal();
  } catch (error) {
    connectButton.hidden = false;
    showArchive(`Архив не обновился. ${error}`, 'error');
  }
}

async function exportReport() {
  const reportId = visibleId;
  if (reportId === null || saving) return;
  saving = true;
  updateSave();
  showText(byId('export-status'), 'Сохранение JPG…');
  try {
    const path = await invoke('save_jpg', { reportId });
    showText(byId('export-status'), path ? `JPG сохранён в ${path}` : '');
  } catch (error) {
    showText(byId('export-status'), `Не удалось сохранить JPG. ${error}`);
  } finally {
    saving = false;
    updateSave();
  }
}

async function checkForUpdate(manual = false) {
  if (updateButton.disabled) return;
  updateButton.disabled = true;
  if (manual) showText(updateStatus, 'Проверяем обновления…');
  try {
    updateVersion = await invoke('check_for_update');
    const label = updateVersion ? `Установить ${updateVersion}` : 'Проверить обновления';
    byId('update-label').textContent = label;
    updateButton.title = label;
    showText(updateStatus, updateVersion
      ? `Доступно обновление YM Stats ${updateVersion}.`
      : manual ? 'Установлена последняя версия.' : '');
  } catch (error) {
    if (manual) showText(updateStatus, `Не удалось проверить обновления. ${error}`);
  } finally {
    updateButton.disabled = false;
  }
}

updateButton.addEventListener('click', async () => {
  if (!updateVersion) {
    await checkForUpdate(true);
    return;
  }
  updateButton.disabled = true;
  showText(updateStatus, 'Скачиваем и устанавливаем обновление…');
  try {
    await invoke('install_update', { version: updateVersion });
  } catch (error) {
    showText(updateStatus, `Не удалось установить обновление. ${error}`);
    updateButton.disabled = false;
  }
});

function dismissAccount() {
  if (model.authOnly) void getCurrentWindow().close();
  else account.close();
}

function setAccountOperation(operation) {
  accountOperation = operation;
  yandexLogin.disabled = operation !== null;
  accountSubmit.disabled = operation !== null;
  accountCancel.hidden = operation !== 'oauth';
  if (operation !== 'oauth') {
    accountDevice.hidden = true;
    accountCode.value = '';
  }
}

async function cancelAccountLogin(dismiss = false) {
  if (accountOperation !== 'oauth' || accountCancel.disabled) return;
  accountCancel.disabled = true;
  try {
    await invoke('cancel_yandex_login');
    if (dismiss && accountOperation !== 'verifying') dismissAccount();
  } catch (error) {
    showText(accountStatus, String(error));
  } finally {
    accountCancel.disabled = false;
  }
}

function closeAccount() {
  if (accountOperation === 'oauth') void cancelAccountLogin(true);
  else if (accountOperation === null) dismissAccount();
}

byId('account-close').addEventListener('click', closeAccount);
account.addEventListener('cancel', event => {
  event.preventDefault();
  closeAccount();
});
account.addEventListener('close', () => {
  token.value = '';
  byId('account-manual').open = false;
  showText(accountStatus);
});

async function connectAccount(command, args, operation, status) {
  if (accountOperation !== null) return;
  setAccountOperation(operation);
  showText(accountStatus, status);
  try {
    const archive = await invoke(command, args);
    if (!archive) {
      showText(accountStatus);
      return;
    }
    account.close();
    updateArchive(archive);
    showArchive('');
    connectButton.hidden = true;
    requestReport();
  } catch (error) {
    showText(accountStatus, String(error));
  } finally {
    setAccountOperation(null);
  }
}

yandexLogin.addEventListener('click', () => {
  const onStep = new Channel();
  onStep.onmessage = step => {
    if (accountOperation !== 'oauth' || !account.open) return;
    if (step.kind === 'waiting') {
      accountCode.value = step.code;
      accountDevice.hidden = false;
      accountCode.select();
      showText(accountStatus, 'Ждём подтверждения в браузере…');
    }
    if (step.kind === 'verifying') {
      setAccountOperation('verifying');
      showText(accountStatus, 'Проверяем доступ к истории…');
    }
  };
  void connectAccount('connect_yandex', { onStep }, 'oauth', 'Запрашиваем код устройства…');
});

accountCode.addEventListener('click', () => accountCode.select());
accountCancel.addEventListener('click', () => void cancelAccountLogin());
byId('account-form').addEventListener('submit', event => {
  event.preventDefault();
  if (!token.value.trim()) return;
  void connectAccount('connect_account', { token: token.value }, 'verifying', 'Проверяем токен…');
});

for (const button of document.querySelectorAll('[data-window]')) {
  button.addEventListener('click', () => void getCurrentWindow()[button.dataset.window]());
}

for (const button of document.querySelectorAll('button[data-mode]')) {
  button.setAttribute('aria-label', button.title);
  button.addEventListener('click', () => {
    if (!model.today) return;
    const kind = button.dataset.mode;
    if (kind === 'rolling') {
      picker.close();
      selectPeriod({ kind });
    } else picker.open(kind, button);
  });
}

function applySidebar(collapsed) {
  byId('workspace').classList.toggle('collapsed', collapsed);
  const button = byId('collapse');
  button.title = collapsed ? 'Развернуть меню' : 'Свернуть меню';
  button.setAttribute('aria-label', button.title);
  button.setAttribute('aria-expanded', String(!collapsed));
  picker.place();
}

byId('collapse').addEventListener('click', () => {
  if (!model.today || model.authOnly) return;
  const collapsed = !byId('workspace').classList.contains('collapsed');
  applySidebar(collapsed);
  void invoke('set_sidebar_collapsed', { collapsed }).catch(error => {
    showText(byId('theme-warning'), String(error));
  });
});

byId('theme-button').addEventListener('click', event => {
  if (!model.today) return;
  picker.open('theme', event.currentTarget);
  void reloadThemes(true);
});
save.addEventListener('click', exportReport);
connectButton.addEventListener('click', () => account.showModal());

importArchiveButton.addEventListener('click', async () => {
  importArchiveButton.disabled = true;
  const status = byId('import-status');
  showText(status, 'Импортируем архив…');
  try {
    const result = await invoke('import_archive');
    if (!result) {
      showText(status);
      return;
    }
    updateArchive(result.archive);
    requestReport();
    showText(status, `Импорт завершён. Новых записей — ${new Intl.NumberFormat('ru').format(result.added)}.`);
  } catch (error) {
    showText(status, `Не удалось импортировать архив. ${error}`);
  } finally {
    importArchiveButton.disabled = false;
  }
});

async function start() {
  try {
    const initial = await invoke('bootstrap');
    Object.assign(model, initial);
    if (model.authOnly) {
      byId('workspace').hidden = true;
      account.showModal();
      return;
    }
    applySidebar(initial.sidebarCollapsed);
    requestReport();
    if (initial.warning) showText(byId('theme-warning'), initial.warning);
    void reloadThemes();
    void refreshArchive();
    if (initial.updatesEnabled) {
      updateButton.hidden = false;
      void checkForUpdate();
    }
    setInterval(() => {
      if (!document.hidden) void reloadThemes(true);
    }, 2000);
  } catch (error) {
    report.setAttribute('aria-busy', 'false');
    showMessage('Не удалось открыть приложение', String(error));
  }
}

void start();
