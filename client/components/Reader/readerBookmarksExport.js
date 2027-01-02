import {highlightColorMeta} from './readerHighlightsUtils';

const COLOR_BADGES = Object.freeze({
    yellow: '🟡',
    green: '🟢',
    blue: '🔵',
    pink: '🩷',
    purple: '🟣',
});

function formatExportDate(value = '') {
    if (!value) return '';
    const date = new Date(value);
    if (Number.isNaN(date.getTime()))
        return '';
    return date.toISOString().slice(0, 10);
}

function filenameStem(title) {
    const cleaned = String(title || '')
        // eslint-disable-next-line no-control-regex
        .replace(/[<>:"/\\|?*\u0000-\u001F]/g, ' ')
        .replace(/\s+/g, ' ')
        .trim();
    return Array.from(cleaned).slice(0, 80).join('').trimEnd() || 'notes';
}

export function sanitizeMarkdownFilename(title = '') {
    return `${filenameStem(title)}-notes.md`;
}

export function hasQuote(item) {
    return Boolean(String(item?.excerpt || '').trim());
}

function singleLine(value) {
    return String(value || '').trim().replace(/[\r\n]+/g, ' ');
}

function prepareBookmarks({
    title = '',
    author = '',
    series = '',
    bookmarks = [],
    contents = [],
} = {}) {
    const sectionTitles = new Map();
    for (const entry of (Array.isArray(contents) ? contents : [])) {
        if (entry && entry.id && entry.title)
            sectionTitles.set(String(entry.id), singleLine(entry.title));
    }

    const rows = (Array.isArray(bookmarks) ? bookmarks : []).filter(Boolean)
        .sort((a, b) => (Number(a.percent) || 0) - (Number(b.percent) || 0)
            || (Number(a.textOffset) || 0) - (Number(b.textOffset) || 0)
            || String(a.createdAt || '').localeCompare(String(b.createdAt || '')))
        .map(item => ({
            chapter: sectionTitles.get(String(item.sectionId || '')) || singleLine(item.title) || 'Закладка',
            percent: `${Math.round(Math.max(0, Math.min(1, Number(item.percent) || 0)) * 100)}%`,
            date: formatExportDate(item.createdAt),
            color: highlightColorMeta(item.color),
            excerpt: String(item.excerpt || '').trim().replace(/\r\n?/g, '\n'),
            note: String(item.note || '').trim().replace(/\r\n?/g, '\n'),
        }));
    return {title: singleLine(title) || 'Книга', author: singleLine(author), series: singleLine(series), rows};
}

export function formatBookmarksMarkdown(options = {}) {
    return renderMarkdown(prepareBookmarks(options));
}

// Keep book text literal in Obsidian, including embedded images and wiki links.
function markdownText(text) {
    return text.replace(/[\\`*_<>[\]~|]/g, '\\$&').replace(/^([#+-])(?=\s)/gm, '\\$1');
}

function renderMarkdown({title, author, series, rows}, quotesOnly = false) {
    const literal = quotesOnly ? markdownText : value => value;
    const lines = [`# ${literal(title)}`];
    if (author) lines.push(`**Автор:** ${literal(author)}  `);
    if (series) lines.push(`**Серия:** ${literal(series)}  `);
    lines.push(`**Экспорт:** ${formatExportDate(new Date())}`, '');

    if (!rows.length) {
        lines.push('_Закладок и цитат пока нет._');
        return `${lines.join('\n')}\n`;
    }

    let lastChapter = '';
    for (const {chapter, percent, date, color, excerpt, note} of rows) {
        if (chapter !== lastChapter) {
            lines.push(`## ${literal(chapter)}`);
            lines.push('');
            lastChapter = chapter;
        }

        const badge = color ? `${COLOR_BADGES[color.id]} ${color.label}` : '';
        const metaParts = [percent, date, badge].filter(Boolean);

        if (excerpt) {
            for (const quoteLine of literal(excerpt).split('\n'))
                lines.push(`> ${quoteLine}`);
            lines.push('');
        }
        if (note) {
            lines.push(quotesOnly ? `**Заметка:** ${literal(note)}` : note);
            lines.push('');
        }
        if (!excerpt && !note) {
            lines.push(`- ${chapter}`);
            lines.push('');
        }
        if (metaParts.length) {
            lines.push(`_${metaParts.join(' · ')}_`);
            lines.push('');
        }
    }

    return `${lines.join('\n').trimEnd()}\n`;
}

function csvCell(value) {
    // Double quotes alone do not prevent spreadsheet formula evaluation.
    const safe = /^[=+\-@\t]/.test(value) ? "'" + value : value;
    return '"' + safe.replace(/"/g, '""').replace(/\n/g, '\r\n') + '"';
}

function renderCsv({title, author, series, rows}) {
    const header = ['Книга', 'Автор', 'Серия', 'Глава', 'Позиция', 'Цитата', 'Заметка', 'Цвет', 'Дата'];
    const cells = rows.map(row => [title, author, series, row.chapter, row.percent, row.excerpt,
        row.note, row.color?.label || '', row.date]);
    return '\uFEFF' + [header, ...cells].map(row => row.map(csvCell).join(',')).join('\r\n') + '\r\n';
}

function renderText({title, author, series, rows}) {
    const lines = [title];
    if (author) lines.push(`Автор: ${author}`);
    if (series) lines.push(`Серия: ${series}`);
    for (const row of rows) {
        lines.push('', [row.chapter, row.percent, row.date, row.color?.label].filter(Boolean).join(' · '), row.excerpt);
        if (row.note) lines.push(`Заметка: ${row.note}`);
    }
    return lines.join('\n') + '\n';
}

export const quoteFormats = [
    {id: 'csv', label: 'CSV', type: 'text/csv', render: renderCsv},
    {id: 'md', label: 'Markdown', type: 'text/markdown', render: data => renderMarkdown(data, true)},
    {id: 'txt', label: 'TXT', type: 'text/plain', render: renderText},
];

export function quoteFile(options, format) {
    const spec = quoteFormats.find(item => item.id === format);
    const bookmarks = options.bookmarks?.filter(hasQuote);
    if (!spec || !bookmarks?.length) return null;
    const data = prepareBookmarks({...options, bookmarks});
    return {name: `${filenameStem(data.title)}-quotes.${format}`, type: spec.type, text: spec.render(data)};
}

export function downloadBookmarksMarkdown(options = {}) {
    return downloadExport({name: sanitizeMarkdownFilename(options.title), type: 'text/markdown', text: formatBookmarksMarkdown(options)});
}

export function downloadExport(file) {
    if (!file || typeof document === 'undefined' || typeof Blob === 'undefined' || typeof URL === 'undefined')
        return false;

    const blob = new Blob([file.text], {type: `${file.type};charset=utf-8`});
    const url = URL.createObjectURL(blob);
    const link = document.createElement('a');
    try {
        link.href = url;
        link.download = file.name;
        link.style.display = 'none';
        document.body.appendChild(link);
        link.click();
        return true;
    } finally {
        link.remove();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
    }
}

export async function copyBookmarksMarkdown(options = {}) {
    const markdown = formatBookmarksMarkdown(options);
    if (typeof navigator !== 'undefined' && navigator.clipboard && navigator.clipboard.writeText) {
        await navigator.clipboard.writeText(markdown);
        return markdown;
    }
    if (typeof document !== 'undefined') {
        const area = document.createElement('textarea');
        area.value = markdown;
        area.setAttribute('readonly', 'readonly');
        area.style.position = 'fixed';
        area.style.opacity = '0';
        document.body.appendChild(area);
        area.select();
        document.execCommand('copy');
        document.body.removeChild(area);
    }
    return markdown;
}
