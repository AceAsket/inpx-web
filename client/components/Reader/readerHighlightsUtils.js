import {escapeRegExp} from './readerTextUtils';

export const HIGHLIGHT_COLORS = Object.freeze([
    {id: 'yellow', label: 'Жёлтый', swatch: '#f6d55c'},
    {id: 'green', label: 'Зелёный', swatch: '#67c587'},
    {id: 'blue', label: 'Синий', swatch: '#63a9f5'},
    {id: 'pink', label: 'Розовый', swatch: '#f28ab2'},
    {id: 'purple', label: 'Фиолетовый', swatch: '#b58ef2'},
]);

const HIGHLIGHT_COLOR_SET = new Set(HIGHLIGHT_COLORS.map((item) => item.id));

export function normalizeHighlightColor(value = '') {
    const normalized = String(value || '').trim().toLowerCase();
    return HIGHLIGHT_COLOR_SET.has(normalized) ? normalized : '';
}

export function highlightColorMeta(value = '') {
    const id = normalizeHighlightColor(value);
    return HIGHLIGHT_COLORS.find((item) => item.id === id) || null;
}

function buildExcerptPattern(excerpt = '') {
    const tokens = String(excerpt || '')
        .trim()
        .split(/\s+/)
        .filter(Boolean)
        .slice(0, 80);
    if (!tokens.length)
        return null;
    try {
        return new RegExp(tokens.map((token) => escapeRegExp(token)).join('\\s+'), 'i');
    } catch (e) {
        return null;
    }
}

function isSkippableNode(node) {
    let parent = node && node.parentElement;
    while (parent) {
        const tag = String(parent.tagName || '').toUpperCase();
        if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'MARK' || tag === 'TEXTAREA' || tag === 'NOSCRIPT')
            return true;
        if (parent.classList && parent.classList.contains('reader-page-footnotes'))
            return true;
        parent = parent.parentElement;
    }
    return false;
}

function wrapTextMatch(textNode, matchIndex, matchLength, color, bookmarkId) {
    const value = String(textNode.nodeValue || '');
    const fragment = document.createDocumentFragment();
    if (matchIndex > 0)
        fragment.appendChild(document.createTextNode(value.slice(0, matchIndex)));

    const mark = document.createElement('mark');
    mark.className = `reader-highlight reader-highlight--${color}`;
    mark.dataset.bookmarkId = bookmarkId;
    mark.setAttribute('tabindex', '0');
    mark.setAttribute('role', 'button');
    mark.textContent = value.slice(matchIndex, matchIndex + matchLength);
    fragment.appendChild(mark);

    const end = matchIndex + matchLength;
    if (end < value.length)
        fragment.appendChild(document.createTextNode(value.slice(end)));

    if (textNode.parentNode)
        textNode.parentNode.replaceChild(fragment, textNode);
}

function tryWrapAcrossBlock(block, pattern, color, bookmarkId) {
    const walker = document.createTreeWalker(block, NodeFilter.SHOW_TEXT);
    const nodes = [];
    let combined = '';
    while (walker.nextNode()) {
        const node = walker.currentNode;
        if (isSkippableNode(node))
            continue;
        const text = String(node.nodeValue || '');
        if (!text)
            continue;
        nodes.push({node, start: combined.length, end: combined.length + text.length});
        combined += text;
    }
    if (!nodes.length || !combined.trim())
        return false;

    const match = pattern.exec(combined);
    if (!match || !match[0])
        return false;

    const matchStart = match.index;
    const matchEnd = matchStart + match[0].length;
    const affected = nodes.filter((entry) => entry.end > matchStart && entry.start < matchEnd);
    if (!affected.length)
        return false;

    for (let index = affected.length - 1; index >= 0; index -= 1) {
        const entry = affected[index];
        const sliceStart = Math.max(0, matchStart - entry.start);
        const sliceEnd = Math.min(entry.end - entry.start, matchEnd - entry.start);
        if (sliceEnd > sliceStart)
            wrapTextMatch(entry.node, sliceStart, sliceEnd - sliceStart, color, bookmarkId);
    }
    return true;
}

export function applyHighlightsToHtml(html = '', bookmarks = []) {
    if (!html || !Array.isArray(bookmarks) || !bookmarks.length || typeof document === 'undefined')
        return html;

    const active = bookmarks.filter((item) => {
        if (!item || !item.id)
            return false;
        const color = normalizeHighlightColor(item.color);
        const excerpt = String(item.excerpt || '').trim();
        return Boolean(color && excerpt.length >= 2);
    });
    if (!active.length)
        return html;

    const host = document.createElement('div');
    host.innerHTML = String(html || '');

    for (const item of active) {
        const color = normalizeHighlightColor(item.color);
        const pattern = buildExcerptPattern(item.excerpt);
        if (!color || !pattern)
            continue;

        let matched = false;
        const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
        const textNodes = [];
        while (walker.nextNode()) {
            const node = walker.currentNode;
            if (!isSkippableNode(node))
                textNodes.push(node);
        }

        for (const textNode of textNodes) {
            const value = String(textNode.nodeValue || '');
            if (!value.trim())
                continue;
            const match = pattern.exec(value);
            if (match && match[0]) {
                wrapTextMatch(textNode, match.index, match[0].length, color, String(item.id));
                matched = true;
                break;
            }
        }

        if (!matched) {
            const blocks = host.querySelectorAll('p, blockquote, li, div.reader-paragraph, div.reader-epigraph, div.reader-cite');
            for (const block of blocks) {
                if (tryWrapAcrossBlock(block, pattern, color, String(item.id))) {
                    matched = true;
                    break;
                }
            }
        }
    }

    return host.innerHTML;
}
