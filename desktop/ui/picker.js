import { calendarWeeks, dateFrom, firstOf, formatDay, formatMonth, formatRange, iso, monday, monthLabel, shiftMonth } from './dates.js';

function node(tag, name, text) {
  const element = document.createElement(tag);
  if (name) element.className = name;
  if (text) element.textContent = text;
  return element;
}

function option(label, className, selected, action) {
  const button = node('button', className, label);
  button.type = 'button';
  button.setAttribute('aria-pressed', String(selected));
  button.addEventListener('click', action);
  return button;
}

export function periodPicker(element, model, selectPeriod, selectTheme) {
  let panel = null;

  function close(focusTrigger = false) {
    if (!panel) return;
    const { trigger } = panel;
    trigger.setAttribute('aria-expanded', 'false');
    element.hidden = true;
    panel = null;
    if (focusTrigger) trigger.focus();
  }

  function place() {
    if (!panel) return;
    const { trigger } = panel;
    const anchor = trigger.getBoundingClientRect();
    const rail = trigger.closest('.sidebar').getBoundingClientRect();
    element.style.left = `${rail.right + 10}px`;
    element.style.top = `${Math.max(51, Math.min(anchor.top, innerHeight - element.offsetHeight - 10))}px`;
  }

  function move(amount, direction) {
    panel.date = shiftMonth(panel.date, amount);
    paint();
    element.querySelector(`[data-direction="${direction}"]:not(:disabled)`)?.focus();
  }

  function switcher(label, step) {
    const controls = node('div', 'picker-switcher');
    for (const [direction, name] of [[-1, 'Предыдущий'], [1, 'Следующий']]) {
      const arrow = node('button');
      arrow.type = 'button';
      arrow.dataset.direction = direction;
      arrow.setAttribute('aria-label', `${name} ${step === 12 ? 'год' : 'месяц'}`);
      arrow.append(node('i', 'chevron'));
      const next = shiftMonth(panel.date, direction * step);
      arrow.disabled = next.getUTCFullYear() < 2 || next.getUTCFullYear() > 9998;
      arrow.addEventListener('click', () => move(direction * step, direction));
      if (direction === 1) controls.append(node('span', null, label));
      controls.append(arrow);
    }
    return controls;
  }

  function choose(anchor) {
    const kind = panel.mode;
    close(true);
    selectPeriod({ kind, anchor });
  }

  function calendar(weekMode) {
    element.append(switcher(formatMonth(panel.date), 1));
    const weekdayRow = node('div', 'weekday-row');
    weekdayRow.setAttribute('aria-hidden', 'true');
    for (const day of ['Пн', 'Вт', 'Ср', 'Чт', 'Пт', 'Сб', 'Вс']) weekdayRow.append(node('span', null, day));
    element.append(weekdayRow);

    const dates = node('div', weekMode ? 'week-list' : 'picker-grid');
    const selected = model.period.kind === panel.mode ? model.period.anchor : null;
    const month = panel.date.getUTCMonth();
    for (const days of calendarWeeks(panel.date)) {
      if (weekMode) {
        const first = iso(days[0]);
        const week = option('', 'week-option', Boolean(selected && iso(monday(dateFrom(selected))) === first), () => choose(first));
        week.setAttribute('aria-label', formatRange(first, iso(days.at(-1))));
        for (const day of days) {
          const label = node('span', null, String(day.getUTCDate()));
          label.classList.toggle('outside', day.getUTCMonth() !== month);
          label.classList.toggle('today', iso(day) === model.today);
          week.append(label);
        }
        dates.append(week);
      } else {
        for (const date of days) {
          const value = iso(date);
          const day = option(String(date.getUTCDate()), 'date-option', value === selected, () => choose(value));
          day.setAttribute('aria-label', formatDay(date));
          day.classList.toggle('outside', date.getUTCMonth() !== month);
          day.classList.toggle('today', value === model.today);
          dates.append(day);
        }
      }
    }
    element.append(dates);
  }

  function months() {
    const year = panel.date.getUTCFullYear();
    element.append(switcher(String(year), 12));
    const grid = node('div', 'month-grid');
    for (let month = 1; month <= 12; month += 1) {
      const date = firstOf(year, month);
      const value = iso(date);
      const button = option(monthLabel(date), 'month-option', model.period.kind === 'month' && model.period.anchor === value, () => choose(value));
      button.setAttribute('aria-label', formatMonth(date));
      grid.append(button);
    }
    element.append(grid);
  }

  function list(choices, selected, select, emptyText) {
    if (choices.length === 0) {
      element.append(node('p', 'picker-empty', emptyText));
      return;
    }
    const options = node('div', 'option-list');
    for (const [value, label] of choices) {
      const button = option(label, 'list-option', value === selected, () => select(value));
      button.dataset.choice = value;
      options.append(button);
    }
    element.append(options);
  }

  function paint() {
    if (!panel) return;
    const title = node('h2', null, { day: 'Выбрать день', week: 'Выбрать неделю', month: 'Выбрать месяц', year: 'Выбрать год', theme: 'Выбрать тему' }[panel.mode]);
    title.id = 'picker-title';
    element.replaceChildren(title);
    switch (panel.mode) {
      case 'day':
      case 'week':
        calendar(panel.mode === 'week');
        break;
      case 'month':
        months();
        break;
      case 'year':
        list(model.archive.years.map(year => [String(year), String(year)]), model.period.kind === 'year' ? model.period.anchor.slice(0, 4) : null,
          value => choose(iso(firstOf(Number(value)))), 'В архиве пока нет записей.');
        break;
      case 'theme':
        list(model.themes.map(theme => [theme.id, theme.title]), model.theme, value => {
          close(true);
          selectTheme(value);
        }, 'Список тем недоступен.');
        break;
    }
    place();
  }

  function open(mode, trigger) {
    const toggle = panel?.mode === mode;
    close();
    if (toggle) return;
    panel = { mode, trigger, date: dateFrom(model.period.anchor ?? model.today) };
    trigger.setAttribute('aria-expanded', 'true');
    element.hidden = false;
    paint();
    (element.querySelector('[aria-pressed="true"]') ?? element.querySelector('.date-option, .week-option, .month-option, .list-option'))?.focus();
  }

  document.addEventListener('pointerdown', event => {
    if (panel && !element.contains(event.target) && !event.target.closest('button[aria-controls="picker"]')) close();
  });
  document.addEventListener('keydown', event => {
    if (panel && event.key === 'Escape') {
      event.preventDefault();
      close(true);
    }
  });
  window.addEventListener('resize', place);

  return {
    open,
    close,
    place,
    refresh(mode) {
      if (panel?.mode !== mode) return;
      const focused = document.activeElement?.dataset.choice;
      paint();
      if (focused) Array.from(element.querySelectorAll('button[data-choice]')).find(button => button.dataset.choice === focused)?.focus();
    },
  };
}
