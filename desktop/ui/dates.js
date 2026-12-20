const monthYear = new Intl.DateTimeFormat('ru', { month: 'long', year: 'numeric', timeZone: 'UTC' });
const monthShort = new Intl.DateTimeFormat('ru', { month: 'short', timeZone: 'UTC' });
const fullDate = new Intl.DateTimeFormat('ru', { dateStyle: 'long', timeZone: 'UTC' });
const dateRange = new Intl.DateTimeFormat('ru', { day: 'numeric', month: 'long', year: 'numeric', timeZone: 'UTC' });

export const modes = {
  rolling: 'Последние 7 дней',
  day: 'День',
  week: 'Неделя',
  month: 'Месяц',
  year: 'Год',
};

export function dateFrom(value) {
  return new Date(`${value}T00:00:00Z`);
}

export function iso(date) {
  return date.toISOString().slice(0, 10);
}

export function addDays(date, count) {
  const result = new Date(date);
  result.setUTCDate(result.getUTCDate() + count);
  return result;
}

export function shiftMonth(date, count) {
  const result = new Date(date);
  result.setUTCMonth(result.getUTCMonth() + count, 1);
  return result;
}

export function firstOf(year, month = 1) {
  return dateFrom(`${String(year).padStart(4, '0')}-${String(month).padStart(2, '0')}-01`);
}

export function monday(date) {
  return addDays(date, -((date.getUTCDay() + 6) % 7));
}

export function calendarWeeks(date) {
  const start = monday(shiftMonth(date, 0));
  const next = shiftMonth(date, 1);
  const weeks = [];
  for (let week = start; week < next; week = addDays(week, 7)) {
    weeks.push(Array.from({ length: 7 }, (_, index) => addDays(week, index)));
  }
  return weeks;
}

export function formatRange(first, last) {
  if (!first || !last) return '';
  return dateRange.formatRange(dateFrom(first), dateFrom(last));
}

export function formatMonth(date) {
  return monthYear.format(date);
}

export function formatDay(date) {
  return fullDate.format(date);
}

export function monthLabel(date) {
  return monthShort.format(date).replace(/\.$/, '');
}
