import {escapeRegExp} from './readerTextUtils';

export const HIGHLIGHT_COLORS = Object.freeze([
    {id: 'yellow', label: 'Жёлтый', swatch: '#f6d55c'},
    {id: 'green', label: 'Зелёный', swatch: '#67c587'},
    {id: 'blue', label: 'Синий', swatch: '#63a9f5'},
    {id: 'pink', label: 'Розовый', swatch: '#f28ab2'},
    {id: 'purple', label: 'Фиолетовый', swatch: '#b58ef2'},
]);

const HIGHLIGHT_COLOR_SET = new Set(HIGHLIGHT_COLORS.map((item) => item.id));
const NON_CONTENT_TAGS = new Set(['SCRIPT', 'STYLE', 'TEXTAREA', 'NOSCRIPT']);
const BLOCK_TAGS = new Set([
    'P', 'DIV', 'LI', 'BLOCKQUOTE', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6',
    'SECTION', 'ARTICLE', 'TR', 'DT', 'DD', 'PRE', 'FIGCAPTION', 'HEADER', 'FOOTER',
]);

export function normalizeHighlightColor(value = '') {
    const normalized = String(value || '').trim().toLowerCase();
    return HIGHLIGHT_COLOR_SET.has(normalized) ? normalized : '';
}

export function highlightColorMeta(value = '') {
    const id = normalizeHighlightColor(value);
    return HIGHLIGHT_COLORS.find((item) => item.id === id) || null;
}

function buildExcerptPattern(excerpt = '', flags = 'gi') {
    const tokens = String(excerpt || '')
        .trim()
        .split(/\s+/)
        .filter(Boolean)
        .slice(0, 80);
    if (!tokens.length)
        return null;
    try {
        return new RegExp(tokens.map((token) => escapeRegExp(token)).join('\\s+'), flags);
    } catch (e) {
        return null;
    }
}

function isNonContentNode(node, root = null) {
    let parent = node && node.parentElement;
    while (parent && parent !== root) {
        const tag = String(parent.tagName || '').toUpperCase();
        if (NON_CONTENT_TAGS.has(tag))
            return true;
        if (parent.classList && parent.classList.contains('reader-page-footnotes'))
            return true;
        parent = parent.parentElement;
    }
    return false;
}

function isInsideHighlightMark(node, root = null) {
    let parent = node && node.parentElement;
    while (parent && parent !== root) {
        if (String(parent.tagName || '').toUpperCase() === 'MARK')
            return true;
        parent = parent.parentElement;
    }
    return false;
}

function closestBlockElement(node, root = null) {
    let parent = node && node.parentElement;
    while (parent && parent !== root) {
        if (BLOCK_TAGS.has(String(parent.tagName || '').toUpperCase()))
            return parent;
        parent = parent.parentElement;
    }
    return root;
}

export function collectHighlightTextMap(root = null, lineBreaks = null) {
    if (!root || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return {text: '', charMap: []};

    const walker = document.createTreeWalker(root, lineBreaks ? NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT : NodeFilter.SHOW_TEXT);
    const chars = [];
    const charMap = [];
    let endsWithSpace = false;
    let lastBlock = null;
    let pendingBreak = false;

    while (walker.nextNode()) {
        const node = walker.currentNode;
        if (node.nodeType === Node.ELEMENT_NODE) {
            if (node.tagName === 'BR' && !isNonContentNode(node, root))
                pendingBreak = true;
            continue;
        }
        if (isNonContentNode(node, root))
            continue;
        const raw = String(node.nodeValue || '');
        if (!raw)
            continue;

        const block = closestBlockElement(node, root);
        const inMark = isInsideHighlightMark(node, root);
        if (chars.length > 0 && !endsWithSpace && block !== lastBlock) {
            chars.push(' ');
            charMap.push(null);
            endsWithSpace = true;
        }
        lastBlock = block;
        // Keep persisted offsets in their original coordinate space. A BR is a
        // separator in the browser's selection string but has no text-node offset.
        if (pendingBreak && chars.length && !endsWithSpace && !/^\s/.test(raw))
            lineBreaks.add(chars.length);
        pendingBreak = false;

        for (let rawIndex = 0; rawIndex < raw.length; rawIndex += 1) {
            const ch = raw[rawIndex];
            if (/\s/.test(ch)) {
                if (chars.length > 0 && !endsWithSpace) {
                    chars.push(' ');
                    charMap.push({node, rawIndex, inMark});
                    endsWithSpace = true;
                }
            } else {
                chars.push(ch);
                charMap.push({node, rawIndex, inMark});
                endsWithSpace = false;
            }
        }
    }

    if (chars.length > 0 && endsWithSpace) {
        chars.pop();
        charMap.pop();
    }

    return {text: chars.join(''), charMap};
}

export function extractHighlightPlainText(html = '', lineBreaks = null) {
    const raw = String(html || '');
    if (!raw)
        return '';
    if (typeof document === 'undefined')
        return raw.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();

    const host = document.createElement('div');
    host.innerHTML = raw;
    return collectHighlightTextMap(host, lineBreaks).text;
}

// A streaming layout appends pages. Resume where the last batch ended, including
// the search cursor for repeated text and pages containing only an image.
export function computePagedHighlightBaseOffsets(documentText = '', pageTexts = [], state = {}) {
    const doc = String(documentText || '');
    const starts = state.offsets || [];
    let searchFrom = state.searchFrom || 0;
    let estimatedOffset = state.estimatedOffset || 0;

    for (let index = 0; index < pageTexts.length; index += 1) {
        const pageText = String(pageTexts[index] || '');
        if (!pageText) {
            starts.push(starts.length ? starts[starts.length - 1] : estimatedOffset);
            continue;
        }

        const needles = [
            pageText.slice(0, 160),
            pageText.slice(0, 100),
            pageText.slice(0, 60),
            pageText.slice(0, 24),
            pageText,
        ].filter((needle, idx, arr) => needle.length >= Math.min(12, pageText.length) && arr.indexOf(needle) === idx);

        let foundAt = -1;
        if (doc) {
            const relaxedStart = searchFrom ? Math.max(starts[starts.length - 1] + 1, searchFrom - 4) : 0;
            for (const needle of needles) {
                // A short, repeated heading far ahead isn't a reliable fallback.
                const end = needle.length <= 24 ? estimatedOffset + 256 + needle.length : doc.length;
                const text = end < doc.length ? doc.slice(0, end) : doc;
                foundAt = text.indexOf(needle, searchFrom);
                if (foundAt < 0 && relaxedStart < searchFrom)
                    foundAt = text.indexOf(needle, relaxedStart);
                if (foundAt >= 0)
                    break;
            }
        }
        if (foundAt < 0)
            foundAt = Math.max(searchFrom, estimatedOffset);

        starts.push(foundAt);
        searchFrom = foundAt + Math.max(1, pageText.length);
        estimatedOffset = Math.max(estimatedOffset, foundAt + pageText.length + 1);
    }

    Object.assign(state, {offsets: starts, searchFrom, estimatedOffset});
    return starts;
}

export function measureSelectionInRoot(root = null, range = null) {
    if (!root || !range || typeof range.comparePoint !== 'function')
        return {textOffset: -1, length: 0};

    const {charMap} = collectHighlightTextMap(root);
    let firstIndex = -1;
    let lastIndex = -1;

    for (let index = 0; index < charMap.length; index += 1) {
        const entry = charMap[index];
        if (!entry)
            continue;
        try {
            const startCmp = range.comparePoint(entry.node, entry.rawIndex);
            if (startCmp < 0)
                continue;
            if (startCmp > 0)
                break;
            const endCmp = range.comparePoint(entry.node, entry.rawIndex + 1);
            if (endCmp <= 0) {
                if (firstIndex < 0)
                    firstIndex = index;
                lastIndex = index;
            } else if (firstIndex >= 0) {
                break;
            }
        } catch (e) {
            continue;
        }
    }

    if (firstIndex < 0)
        return {textOffset: -1, length: 0};

    return {
        textOffset: firstIndex,
        length: Math.max(1, lastIndex - firstIndex + 1),
    };
}

function findSectionElement(host, sectionId = '') {
    const safeId = String(sectionId || '').trim();
    if (!safeId || !host || typeof host.querySelectorAll !== 'function')
        return null;

    if (typeof host.querySelector === 'function' && typeof CSS !== 'undefined' && typeof CSS.escape === 'function') {
        const direct = host.querySelector(`#${CSS.escape(safeId)}`);
        if (direct)
            return direct;
    }

    const candidates = host.querySelectorAll('[id]');
    for (const element of candidates) {
        if (element && element.getAttribute('id') === safeId)
            return element;
    }
    return null;
}

function computeSectionTextRange(charMap, sectionElement) {
    if (!sectionElement || !Array.isArray(charMap) || !charMap.length)
        return null;

    let start = -1;
    let end = -1;
    for (let index = 0; index < charMap.length; index += 1) {
        const entry = charMap[index];
        if (!entry)
            continue;
        if (sectionElement.contains(entry.node)) {
            if (start < 0)
                start = index;
            end = index + 1;
        } else if (start >= 0) {
            break;
        }
    }
    return start >= 0 ? {start, end} : null;
}

function prefixMatchesAt(source, pos, prefix, lineBreaks) {
    if (!prefix || pos < 0 || pos >= source.length)
        return false;
    if (lineBreaks?.size && prefix.includes(' ')) {
        let aligned = '';
        for (let index = 0; index < prefix.length; index += 1) {
            if (prefix[index] === ' ' && lineBreaks.has(pos + aligned.length))
                continue;
            aligned += prefix[index];
        }
        prefix = aligned;
    }
    // Slice in UTF-16 document coordinates before case conversion (e.g. İ).
    const sample = source.slice(pos, pos + prefix.length);
    const expected = prefix.slice(0, sample.length);
    return Boolean(sample.trim()) && (sample === expected || sample.toLowerCase() === expected.toLowerCase());
}

function findPrefixStartNear(source, targetPos, prefix, maxDrift, lineBreaks) {
    const deltas = [0];
    for (let step = 1; step <= maxDrift; step += 1) {
        deltas.push(-step, step);
    }
    for (const delta of deltas) {
        const pos = targetPos + delta;
        if (prefixMatchesAt(source, pos, prefix, lineBreaks))
            return pos;
    }
    return -1;
}

function matchPageBoundaryFragment(source, normExcerpt, spanLength, localStart, localEnd, isRangeMarked, lineBreaks) {
    if (!source || !normExcerpt)
        return null;

    // Case A: quote starts near the end of this page and continues onto the next page
    if (localStart >= 0 && localStart < source.length && localEnd > source.length) {
        if (prefixMatchesAt(source, localStart, normExcerpt, lineBreaks)) {
            if (!isRangeMarked || !isRangeMarked(localStart, source.length))
                return {start: localStart, end: source.length};
        }
        return null;
    }

    // Case B: quote started on a previous page and continues at the beginning of this page
    if (localStart < 0 && localEnd > 0) {
        const skip = -localStart;
        const clipEnd = Math.min(source.length, localEnd);
        if (clipEnd <= 0)
            return null;
        if (skip >= normExcerpt.length) {
            if (spanLength > normExcerpt.length) {
                if (!isRangeMarked || !isRangeMarked(0, clipEnd))
                    return {start: 0, end: clipEnd};
            }
            return null;
        }
        const candidates = [skip];
        if (skip > 0 && normExcerpt[skip - 1] === ' ')
            candidates.push(skip - 1);
        for (const offset of candidates) {
            const remaining = normExcerpt.slice(offset).trimStart();
            if (!remaining)
                continue;
            if (prefixMatchesAt(source, 0, remaining, lineBreaks)) {
                const end = spanLength > normExcerpt.length
                    ? clipEnd
                    : Math.min(source.length, remaining.length, clipEnd + 1);
                if (end > 0 && (!isRangeMarked || !isRangeMarked(0, end)))
                    return {start: 0, end};
            }
        }
    }

    return null;
}

export function selectHighlightMatch(text = '', excerpt = '', options = {}) {
    const source = String(text || '');
    if (!source)
        return null;

    const normExcerpt = String(excerpt || '').replace(/\s+/g, ' ').trim();
    if (!normExcerpt)
        return null;

    const targetOffset = Number(options.textOffset);
    const hasOffset = Number.isFinite(targetOffset) && targetOffset >= 0;
    const baseOffset = Math.max(0, Number(options.baseOffset) || 0);
    const targetLength = Math.max(0, Math.round(Number(options.length) || 0));
    const paged = Boolean(options.paged);
    const sectionRange = options.sectionRange || null;
    const sectionMismatch = Boolean(options.sectionMismatch);
    const isRangeMarked = typeof options.isRangeMarked === 'function' ? options.isRangeMarked : null;
    const documentText = typeof options.documentText === 'string' ? options.documentText : '';

    if (hasOffset) {
        const spanLength = targetLength > 0 ? targetLength : normExcerpt.length;
        const localOffset = targetOffset - baseOffset;
        const localEnd = localOffset + Math.max(1, spanLength);
        if (paged && (localEnd <= 0 || localOffset >= source.length))
            return null;

        const maxDrift = Math.min(2, Math.max(0, Math.min(spanLength, normExcerpt.length) - 1));

        if (paged && documentText) {
            const verifiedDocStart = findPrefixStartNear(documentText, targetOffset, normExcerpt, maxDrift, options.documentLineBreaks);
            if (verifiedDocStart < 0)
                return null;
            const start = Math.max(0, verifiedDocStart - baseOffset);
            const end = Math.min(source.length, verifiedDocStart + spanLength - baseOffset);
            if (end <= start)
                return null;
            if (isRangeMarked && isRangeMarked(start, end))
                return null;
            return {start, end};
        }

        if (paged && (localOffset < 0 || localEnd > source.length)) {
            return matchPageBoundaryFragment(source, normExcerpt, spanLength, localOffset, localEnd, isRangeMarked, options.lineBreaks);
        }

        const matchedStart = findPrefixStartNear(source, localOffset, normExcerpt, maxDrift, options.lineBreaks);
        if (matchedStart < 0)
            return null;
        const matchedEnd = Math.min(source.length, matchedStart + spanLength);
        if (matchedEnd <= matchedStart)
            return null;
        if (isRangeMarked && isRangeMarked(matchedStart, matchedEnd))
            return null;
        return {start: matchedStart, end: matchedEnd};
    }

    const pattern = buildExcerptPattern(excerpt, 'gi');
    if (!pattern)
        return null;

    if (sectionMismatch)
        return null;

    const minStart = sectionRange ? sectionRange.start : 0;
    const maxEnd = sectionRange ? sectionRange.end : source.length;
    pattern.lastIndex = Math.max(0, minStart);
    let iterations = 0;
    let match;
    while ((match = pattern.exec(source)) !== null && iterations < 5000) {
        iterations += 1;
        const matchText = match[0];
        if (!matchText) {
            pattern.lastIndex = match.index + 1;
            continue;
        }
        const start = match.index;
        const end = start + matchText.length;
        if (start >= maxEnd)
            break;
        pattern.lastIndex = start + 1;
        if (end > maxEnd)
            continue;
        if (isRangeMarked && isRangeMarked(start, end))
            continue;
        return {start, end};
    }

    return null;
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

function wrapMappedRange(charMap, matchStart, matchEnd, color, bookmarkId) {
    const spans = [];
    for (let index = matchStart; index < matchEnd; index += 1) {
        const entry = charMap[index];
        if (!entry)
            continue;
        const last = spans[spans.length - 1];
        if (last && last.node === entry.node) {
            last.end = Math.max(last.end, entry.rawIndex + 1);
        } else {
            spans.push({
                node: entry.node,
                start: entry.rawIndex,
                end: entry.rawIndex + 1,
            });
        }
    }
    if (!spans.length)
        return false;

    for (let index = spans.length - 1; index >= 0; index -= 1) {
        const span = spans[index];
        if (span.end > span.start)
            wrapTextMatch(span.node, span.start, span.end - span.start, color, bookmarkId);
    }
    return true;
}

function hasMarkedCharacter(charMap, matchStart, matchEnd) {
    for (let index = matchStart; index < matchEnd; index += 1) {
        const entry = charMap[index];
        if (entry && entry.inMark)
            return true;
    }
    return false;
}

export function isReaderHighlight(item) {
    return !!(item?.id && normalizeHighlightColor(item.color) && String(item.excerpt || '').trim().length >= 2);
}

export function applyHighlightsToHtml(html = '', bookmarks = [], context = {}) {
    if (!html || !Array.isArray(bookmarks) || !bookmarks.length || typeof document === 'undefined')
        return html;

    const active = bookmarks.filter(isReaderHighlight);
    if (!active.length)
        return html;

    const host = document.createElement('div');
    host.innerHTML = String(html || '');

    const paged = Boolean(context && context.paged);
    const baseOffset = Math.max(0, Number(context && context.baseOffset) || 0);
    const pageSectionId = String((context && context.sectionId) || '').trim();
    const documentText = typeof (context && context.documentText) === 'string' ? context.documentText : '';

    const lineBreaks = new Set();
    let textMap = collectHighlightTextMap(host, lineBreaks);
    if (!textMap.text)
        return html;

    for (const item of active) {
        const color = normalizeHighlightColor(item.color);
        if (!color)
            continue;

        const itemSectionId = String(item.sectionId || '').trim();
        const sectionEl = itemSectionId ? findSectionElement(host, itemSectionId) : null;
        const sectionRange = sectionEl ? computeSectionTextRange(textMap.charMap, sectionEl) : null;
        const sectionMismatch = Boolean(
            paged && itemSectionId && pageSectionId && itemSectionId !== pageSectionId && !sectionEl
        );

        const selected = selectHighlightMatch(textMap.text, item.excerpt, {
            textOffset: item.textOffset,
            length: item.length,
            paged,
            baseOffset,
            sectionRange,
            sectionMismatch,
            documentText,
            lineBreaks,
            documentLineBreaks: context?.documentLineBreaks,
            isRangeMarked: (start, end) => hasMarkedCharacter(textMap.charMap, start, end),
        });
        if (!selected)
            continue;

        if (wrapMappedRange(textMap.charMap, selected.start, selected.end, color, String(item.id))) {
            textMap = collectHighlightTextMap(host);
        }
    }

    return host.innerHTML;
}
