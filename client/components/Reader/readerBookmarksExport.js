import {highlightColorMeta} from './readerHighlightsUtils';

const COLOR_BADGES = Object.freeze({
    yellow: '🟡',
    green: '🟢',
    blue: '🔵',
    pink: '🩷',
    purple: '🟣',
});

function formatExportDate(value = '') {
    const date = new Date(value);
    if (Number.isNaN(date.getTime()))
        return '';
    return date.toISOString().slice(0, 10);
}

export function sanitizeMarkdownFilename(title = '') {
    const cleaned = String(title || '')
        // eslint-disable-next-line no-control-regex
        .replace(/[<>:"/\\|?*\u0000-\u001F]/g, ' ')
        .replace(/\s+/g, ' ')
        .trim()
        .slice(0, 80);
    return `${cleaned || 'notes'}-notes.md`;
}

export function formatBookmarksMarkdown({
    title = '',
    author = '',
    series = '',
    bookmarks = [],
    contents = [],
} = {}) {
    const safeTitle = String(title || '').trim() || 'Книга';
    const safeAuthor = String(author || '').trim();
    const safeSeries = String(series || '').trim();
    const sectionTitles = new Map();
    for (const entry of (Array.isArray(contents) ? contents : [])) {
        if (entry && entry.id && entry.title)
            sectionTitles.set(String(entry.id), String(entry.title).trim());
    }

    const lines = [`# ${safeTitle}`];
    if (safeAuthor)
        lines.push(`**Автор:** ${safeAuthor}`);
    if (safeSeries)
        lines.push(`**Серия:** ${safeSeries}`);
    lines.push(`**Экспорт:** ${formatExportDate(new Date().toISOString())}`);
    lines.push('');

    const sorted = (Array.isArray(bookmarks) ? bookmarks : [])
        .slice()
        .sort((left, right) => {
            const pLeft = Number(left && left.percent) || 0;
            const pRight = Number(right && right.percent) || 0;
            if (pLeft !== pRight)
                return pLeft - pRight;
            return String((left && left.createdAt) || '').localeCompare(String((right && right.createdAt) || ''));
        });

    if (!sorted.length) {
        lines.push('_Закладок и цитат пока нет._');
        return `${lines.join('\n')}\n`;
    }

    let lastChapter = '';
    for (const item of sorted) {
        if (!item)
            continue;
        const chapter = sectionTitles.get(String(item.sectionId || ''))
            || String(item.title || '').trim()
            || 'Закладка';
        if (chapter !== lastChapter) {
            lines.push(`## ${chapter}`);
            lines.push('');
            lastChapter = chapter;
        }

        const percent = `${Math.round(Math.max(0, Math.min(1, Number(item.percent) || 0)) * 100)}%`;
        const date = formatExportDate(item.createdAt);
        const colorInfo = highlightColorMeta(item.color);
        const badge = colorInfo ? `${COLOR_BADGES[colorInfo.id] || ''} ${colorInfo.label}`.trim() : '';
        const metaParts = [percent, date, badge].filter(Boolean);

        const excerpt = String(item.excerpt || '').trim();
        const note = String(item.note || '').trim();

        if (excerpt) {
            for (const quoteLine of excerpt.split(/\r?\n/))
                lines.push(`> ${quoteLine}`);
            lines.push('');
        }
        if (note) {
            lines.push(note);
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

export function downloadBookmarksMarkdown(options = {}) {
    if (typeof document === 'undefined' || typeof Blob === 'undefined' || typeof URL === 'undefined')
        return false;

    const markdown = formatBookmarksMarkdown(options);
    const blob = new Blob([markdown], {type: 'text/markdown;charset=utf-8'});
    const url = URL.createObjectURL(blob);
    try {
        const link = document.createElement('a');
        link.href = url;
        link.download = sanitizeMarkdownFilename(options.title);
        link.style.display = 'none';
        document.body.appendChild(link);
        link.click();
        document.body.removeChild(link);
        return true;
    } finally {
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
