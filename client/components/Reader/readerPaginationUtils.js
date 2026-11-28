import he from 'he';
import {escapeHtmlText, normalizeReaderImageAnchor, stripHtml} from './readerTextUtils';

export function normalizeBinaryType(type = '') {
    let result = String(type || '').trim().toLowerCase();
    if (result === 'image/jpg' || result === 'application/octet-stream')
        result = 'image/jpeg';
    return result;
}

export function wrapPagedContentHtml(parts) {
    return `
            <div class="reader-page-content">
                ${parts.join('')}
                <div class="reader-page-spacer" aria-hidden="true"></div>
            </div>
        `;
}

export function wrapPagedFootnotes(html, footnotesHtml) {
    return footnotesHtml ? `<div class="reader-page-layout">${html}${footnotesHtml}</div>` : html;
}

export function isBlankPagedPageUnits(units = []) {
    const html = (Array.isArray(units) ? units : []).join('');
    if (!String(html || '').trim())
        return true;

    if (/<img\b/i.test(html))
        return false;

    return !stripHtml(html).replace(/\s+/g, '').trim();
}

export function extractPagedContentUnits(html = '') {
    if (typeof document === 'undefined')
        return [];

    const host = document.createElement('div');
    host.innerHTML = String(html || '');
    const content = host.querySelector('.reader-page-content') || host;
    return Array.from(content.children || [])
        .filter((child) => !child.classList || !child.classList.contains('reader-page-spacer'))
        .map((child) => child.outerHTML || '')
        .filter((item) => String(item || '').trim());
}

export function collectPagedAnchorIdsFromUnits(units = [], sectionId = '') {
    const ids = new Set();
    const addId = (value = '') => {
        const id = String(value || '').trim();
        if (id)
            ids.add(id);
    };

    addId(sectionId);

    if (typeof document === 'undefined')
        return Array.from(ids);

    const host = document.createElement('div');
    host.innerHTML = (Array.isArray(units) ? units : []).join('');
    for (const node of Array.from(host.querySelectorAll('[id], a[name]'))) {
        addId(node.getAttribute('id'));
        addId(node.getAttribute('name'));
    }
    for (const image of Array.from(host.querySelectorAll('img')))
        addId(normalizeReaderImageAnchor(image.getAttribute('src') || ''));

    return Array.from(ids);
}

export function indexReaderPageFootnotes(root) {
    const references = new Map();
    for (const link of root.querySelectorAll('a[data-reader-target]')) {
        const id = link.dataset.readerTarget;
        references.set(id, references.get(id) || link.hasAttribute('data-reader-note'));
    }

    const notes = new Map();
    for (const target of root.querySelectorAll('[id]')) {
        const id = target.id;
        if (notes.has(id) || !references.has(id))
            continue;
        if (!references.get(id) && !target.closest('.reader-notes, [data-reader-comments]'))
            continue;

        const note = target.cloneNode(true);
        note.removeAttribute('id');
        for (const child of note.querySelectorAll('[id]'))
            child.removeAttribute('id');
        notes.set(id, `<div class="reader-page-footnote" data-reader-footnote="${escapeHtmlText(id)}" tabindex="-1">${note.outerHTML}</div>`);
    }
    return notes;
}

export function buildPagedFootnotesHtml(parts, {showPageFootnotes, readerPageFootnotes, ariaLabel = ''} = {}) {
    if (!showPageFootnotes || !readerPageFootnotes || !readerPageFootnotes.size)
        return '';

    const notes = new Set();
    for (const part of parts) {
        for (const match of part.matchAll(/<a\b[^>]*\sdata-reader-target="([^"]+)"/g)) {
            const id = match[1].includes('&') ? he.decode(match[1], {isAttributeValue: true}) : match[1];
            const note = readerPageFootnotes.get(id);
            if (note)
                notes.add(note);
        }
    }
    return notes.size ? `<aside class="reader-page-footnotes" aria-label="${ariaLabel}">${Array.from(notes).join('')}</aside>` : '';
}

export function splitTextIntoReadableChunks(text = '', targetLength = 420, minChunkLength = 140) {
    const source = String(text || '').replace(/\s+/g, ' ').trim();
    if (!source)
        return [];

    const sentenceParts = source.match(/[^.!?…]+(?:[.!?…]+|$)/g) || [source];
    const chunks = [];
    let current = '';

    const pushCurrent = () => {
        const value = String(current || '').trim();
        if (value)
            chunks.push(value);
        current = '';
    };

    const pushWords = (sentence = '') => {
        const words = String(sentence || '').trim().split(/\s+/).filter(Boolean);
        if (!words.length)
            return;

        let part = '';
        for (const word of words) {
            const candidate = (part ? `${part} ${word}` : word);
            if (part && candidate.length > targetLength) {
                chunks.push(part);
                part = word;
            } else {
                part = candidate;
            }
        }

        if (part)
            chunks.push(part);
    };

    for (const sentence of sentenceParts.map((item) => String(item || '').trim()).filter(Boolean)) {
        const candidate = (current ? `${current} ${sentence}` : sentence);
        if (!current || candidate.length <= targetLength) {
            current = candidate;
            continue;
        }

        if (current.length >= minChunkLength)
            pushCurrent();

        if (sentence.length > targetLength) {
            if (current)
                pushCurrent();
            pushWords(sentence);
        } else {
            current = sentence;
        }
    }

    if (current)
        pushCurrent();

    return chunks.filter(Boolean);
}

export function wrapSplitTextChunks(root, unit = {}, chunks = []) {
    const safeChunks = (Array.isArray(chunks) ? chunks : []).map((item) => String(item || '').trim()).filter(Boolean);
    if (safeChunks.length <= 1)
        return [];

    let first = true;
    return safeChunks.map((chunk) => {
        const clone = root.cloneNode(false);
        clone.textContent = chunk;
        const result = {
            html: clone.outerHTML,
            breakBefore: (first ? !!unit.breakBefore : false),
            sectionId: (first ? String(unit.sectionId || root.id || '').trim() : ''),
        };
        first = false;
        return result;
    }).filter((item) => String(item.html || '').trim());
}

export function wrapSplitHtmlChunks(root, unit = {}, chunks = []) {
    const safeChunks = (Array.isArray(chunks) ? chunks : []).map((item) => String(item || '').trim()).filter(Boolean);
    if (safeChunks.length <= 1)
        return [];

    let first = true;
    return safeChunks.map((chunk) => {
        const clone = root.cloneNode(false);
        clone.innerHTML = chunk;
        const result = {
            html: clone.outerHTML,
            breakBefore: (first ? !!unit.breakBefore : false),
            sectionId: (first ? String(unit.sectionId || root.id || '').trim() : ''),
        };
        first = false;
        return result;
    }).filter((item) => String(item.html || '').trim());
}

export function getPagedMeasureTextFont(root = null, {fontSize = 18, fontFamilyCss = 'serif'} = {}) {
    const safeFontSize = Math.max(12, Number(fontSize || 18) || 18);
    const family = fontFamilyCss || 'serif';
    const tagName = String((root && root.tagName) || '').toLowerCase();
    const className = String((root && root.className) || '');
    const isHeading = /^h[1-6]$/.test(tagName) || className.includes('reader-section-heading') || className.includes('reader-subtitle');
    const isTitle = tagName === 'h1';
    const weight = (isHeading || isTitle ? '700' : '400');
    const size = isTitle
        ? Math.max(safeFontSize * 2.3, safeFontSize + 18)
        : (isHeading ? Math.max(safeFontSize * 1.75, safeFontSize + 8) : safeFontSize);
    return `${weight} ${Math.round(size)}px ${family}`;
}

export function getPagedInlineTextFont(root = null, token = {}, fontOptions = {}) {
    const baseFont = getPagedMeasureTextFont(root, fontOptions);
    const parts = baseFont.split(/\s+/);
    const familyStart = Math.max(0, parts.findIndex((item) => /px$/.test(item)));
    const sizeAndFamily = familyStart >= 0 ? parts.slice(familyStart).join(' ') : baseFont;
    const style = token.italic ? 'italic' : 'normal';
    const weight = token.bold ? '700' : (/^700\s/.test(baseFont) ? '700' : '400');
    return `${style} ${weight} ${sizeAndFamily}`;
}

export function getFastPagedRootMarginLines(root = null, isPagedMode = true) {
    const tagName = String((root && root.tagName) || '').toLowerCase();
    const className = String((root && root.className) || '');
    if (/^h[1-6]$/.test(tagName) || className.includes('reader-section-heading') || className.includes('reader-subtitle'))
        return 1.3;
    if (className.includes('reader-epigraph') || className.includes('reader-cite') || tagName === 'blockquote')
        return 0.8;
    if (className.includes('reader-poem') || className.includes('reader-stanza') || className.includes('reader-image-block'))
        return 0.65;
    if (className.includes('reader-epigraph-author'))
        return 0.35;
    return (isPagedMode ? 0.45 : 1);
}

export function canFastMeasurePagedRoot(root = null) {
    if (!root || root.nodeType !== Node.ELEMENT_NODE)
        return false;

    const tagName = String(root.tagName || '').toLowerCase();
    const className = String(root.className || '');
    if (className.includes('reader-image-block') || className.includes('reader-empty-line'))
        return true;

    if (root.querySelector && root.querySelector('table, pre, code, svg, video, audio'))
        return false;

    if (root.querySelector && root.querySelector('img'))
        return className.includes('reader-image-block');

    return (
        tagName === 'p'
        || tagName === 'blockquote'
        || tagName === 'div'
        || /^h[1-6]$/.test(tagName)
        || className.includes('reader-paragraph')
        || className.includes('reader-epigraph')
        || className.includes('reader-cite')
        || className.includes('reader-section-heading')
        || className.includes('reader-subtitle')
        || className.includes('reader-epigraph-author')
        || className.includes('reader-poem')
        || className.includes('reader-stanza')
        || className.includes('reader-opening-title')
    );
}

export function isFastPagedContainerRoot(root = null) {
    if (!root || root.nodeType !== Node.ELEMENT_NODE)
        return false;

    const className = String(root.className || '');
    return (
        className.includes('reader-poem')
        || className.includes('reader-stanza')
        || className.includes('reader-epigraph')
        || className.includes('reader-cite')
    );
}

export function getFastPagedChildElements(root = null) {
    if (!root || root.nodeType !== Node.ELEMENT_NODE)
        return [];

    return Array.from(root.childNodes || [])
        .map((child) => {
            if (child.nodeType === Node.ELEMENT_NODE)
                return child;
            if (child.nodeType === Node.TEXT_NODE && String(child.textContent || '').trim()) {
                const p = document.createElement('p');
                p.className = 'reader-paragraph';
                p.textContent = String(child.textContent || '').trim();
                return p;
            }
            return null;
        })
        .filter(Boolean);
}

export function inlineWrapperForElement(element = null) {
    if (!element || element.nodeType !== Node.ELEMENT_NODE)
        return null;

    const tagName = String(element.tagName || '').toLowerCase();
    const className = String(element.className || '').trim();
    if (tagName === 'strong' || tagName === 'b')
        return {open: '<strong>', close: '</strong>', bold: true};
    if (tagName === 'em' || tagName === 'i')
        return {open: '<em>', close: '</em>', italic: true};
    if (tagName === 'a' && element.classList.contains('reader-inline-link')) {
        const href = element.getAttribute('href') || '#';
        const target = element.getAttribute('data-reader-target') || '';
        const targetAttr = target ? ` data-reader-target="${escapeHtmlText(target)}"` : '';
        const linkClass = String(element.className || 'reader-inline-link').trim();
        return {
            open: `<a class="${escapeHtmlText(linkClass)}" href="${escapeHtmlText(href)}"${targetAttr}>`,
            close: '</a>',
        };
    }
    if (tagName === 'span' && className === 'reader-inline-link')
        return {open: '<span class="reader-inline-link">', close: '</span>'};
    if (tagName === 'span')
        return {open: '<span>', close: '</span>'};

    return null;
}

export function buildPagedInlineTokens(root = null) {
    if (!root || root.nodeType !== Node.ELEMENT_NODE)
        return [];

    const tokens = [];
    const walk = (node, state = {}) => {
        if (!node)
            return;

        if (node.nodeType === Node.TEXT_NODE) {
            const parts = String(node.textContent || '').split(/(\s+)/).filter((item) => item.length);
            for (const part of parts) {
                if (!part.trim())
                    continue;
                tokens.push({
                    text: part,
                    html: `${state.open || ''}${escapeHtmlText(part)}${state.close || ''}`,
                    bold: !!state.bold,
                    italic: !!state.italic,
                    breakLine: false,
                });
            }
            return;
        }

        if (node.nodeType !== Node.ELEMENT_NODE)
            return;

        const tagName = String(node.tagName || '').toLowerCase();
        if (tagName === 'br') {
            tokens.push({text: '', html: '<br>', breakLine: true});
            return;
        }

        const wrapper = inlineWrapperForElement(node);
        const nextState = wrapper
            ? {
                open: `${state.open || ''}${wrapper.open}`,
                close: `${wrapper.close}${state.close || ''}`,
                bold: !!(state.bold || wrapper.bold),
                italic: !!(state.italic || wrapper.italic),
            }
            : state;

        for (const child of Array.from(node.childNodes || []))
            walk(child, nextState);
    };

    for (const child of Array.from(root.childNodes || []))
        walk(child, {});

    return tokens;
}

export function getPagedUnitRoot(unit = {}) {
    if (!unit || typeof document === 'undefined')
        return null;

    const html = String(unit.html || '').trim();
    if (!html)
        return null;

    const host = document.createElement('div');
    host.innerHTML = html;
    if (host.childNodes.length !== 1 || !host.firstChild || host.firstChild.nodeType !== Node.ELEMENT_NODE)
        return null;

    return host.firstChild;
}

export function describePagedUnitRoot(root = null) {
    if (!root || root.nodeType !== Node.ELEMENT_NODE)
        return 'unknown';

    const tagName = String(root.tagName || 'node').toLowerCase();
    const classNames = String(root.className || '')
        .split(/\s+/)
        .filter((name) => /^reader-/.test(name))
        .slice(0, 2);
    return [tagName].concat(classNames).join('.');
}

export function estimatePagedTextLinesForRoot(root = null, ctx = {}) {
    if (!canFastMeasurePagedRoot(root))
        return 0;

    const className = String(root.className || '');
    if (className.includes('reader-empty-line'))
        return 1;

    if (className.includes('reader-image-block'))
        return Math.max(6, Math.round(ctx.getLineBudget() * (ctx.isCompactLayout ? 0.42 : 0.52)));

    if (isFastPagedContainerRoot(root)) {
        const childLines = getFastPagedChildElements(root)
            .reduce((acc, child) => acc + Math.max(1, estimatePagedTextLinesForRoot(child, ctx) || 1), 0);
        const frameLines = className.includes('reader-epigraph') || className.includes('reader-cite') ? 1 : 0;
        return Math.max(1, childLines + frameLines);
    }

    const text = String(root.textContent || '').replace(/\s+/g, ' ').trim();
    if (!text)
        return 1;

    const context = ctx.getMeasureContext();
    const width = ctx.getColumnWidth();
    if (!context || !width)
        return Math.max(1, Math.ceil(text.length / (ctx.isCompactLayout ? 28 : 72)));

    const inlineTokens = buildPagedInlineTokens(root);
    const words = inlineTokens.length ? inlineTokens : text.split(/\s+/).filter(Boolean).map((word) => ({text: word}));
    let lines = 1;
    let currentWidth = 0;
    const spaceWidth = Math.max(3, context.measureText(' ').width || 4);

    for (const word of words) {
        if (word.breakLine) {
            lines += 1;
            currentWidth = 0;
            continue;
        }

        context.font = getPagedInlineTextFont(root, word, ctx.fontOptions);
        const wordWidth = Math.max(1, context.measureText(word.text || '').width || 1);
        if (currentWidth > 0 && currentWidth + spaceWidth + wordWidth > width) {
            lines += 1;
            currentWidth = wordWidth;
        } else {
            currentWidth += (currentWidth > 0 ? spaceWidth : 0) + wordWidth;
        }
    }

    const marginLines = getFastPagedRootMarginLines(root, ctx.isPagedMode);
    return Math.max(1, lines + marginLines);
}

export function splitTextRootByLineBudget(root = null, unit = {}, maxLines = 1, ctx = {}) {
    if (!root || maxLines <= 1)
        return [];

    const context = ctx.getMeasureContext();
    const width = ctx.getColumnWidth();
    const text = String(root.textContent || '').replace(/\s+/g, ' ').trim();
    if (!context || !width || !text)
        return [];

    const inlineTokens = buildPagedInlineTokens(root);
    const words = inlineTokens.length
        ? inlineTokens
        : text.split(/\s+/).filter(Boolean).map((word) => ({text: word, html: escapeHtmlText(word)}));
    const chunks = [];
    const marginLines = getFastPagedRootMarginLines(root, ctx.isPagedMode);
    const usableLines = Math.max(1, maxLines - marginLines);
    let current = [];
    let currentWidth = 0;
    let currentLines = 1;
    const spaceWidth = Math.max(3, context.measureText(' ').width || 4);

    const pushCurrent = () => {
        const value = current.map((token) => token.html || escapeHtmlText(token.text || '')).join(' ').trim();
        if (value)
            chunks.push(value);
        current = [];
        currentWidth = 0;
        currentLines = 1;
    };

    for (const word of words) {
        if (word.breakLine) {
            pushCurrent();
            continue;
        }

        context.font = getPagedInlineTextFont(root, word, ctx.fontOptions);
        const wordWidth = Math.max(1, context.measureText(word.text || '').width || 1);
        const wraps = currentWidth > 0 && currentWidth + spaceWidth + wordWidth > width;
        if (wraps && currentLines >= usableLines && current.length)
            pushCurrent();

        if (currentWidth > 0 && currentWidth + spaceWidth + wordWidth > width) {
            currentLines += 1;
            currentWidth = wordWidth;
        } else {
            currentWidth += (currentWidth > 0 ? spaceWidth : 0) + wordWidth;
        }

        current.push(word);
    }

    pushCurrent();
    return wrapSplitHtmlChunks(root, unit, chunks);
}

export function splitContainerRootByLineBudget(root = null, unit = {}, maxLines = 1, ctx = {}) {
    if (!root || maxLines <= 1)
        return [];

    const children = getFastPagedChildElements(root);
    if (children.length <= 1)
        return splitTextRootByLineBudget(root, unit, maxLines, ctx);

    const chunks = [];
    let currentHtml = [];
    let currentLines = 0;
    const frameLines = String(root.className || '').includes('reader-epigraph') || String(root.className || '').includes('reader-cite') ? 1 : 0;
    const usableLines = Math.max(1, maxLines - frameLines);

    const pushCurrent = () => {
        if (currentHtml.length)
            chunks.push(currentHtml.join(''));
        currentHtml = [];
        currentLines = 0;
    };

    for (const child of children) {
        const childLines = Math.max(1, estimatePagedTextLinesForRoot(child, ctx) || 1);
        if (currentHtml.length && currentLines + childLines > usableLines)
            pushCurrent();

        if (childLines > usableLines) {
            const splitChild = splitFastRootByLineBudget(child, {
                html: child.outerHTML,
                breakBefore: false,
                sectionId: '',
            }, usableLines, ctx);
            if (splitChild.length) {
                for (const part of splitChild) {
                    if (currentHtml.length)
                        pushCurrent();
                    chunks.push(part.html);
                }
                continue;
            }
        }

        currentHtml.push(child.outerHTML);
        currentLines += childLines;
    }

    pushCurrent();
    return wrapSplitHtmlChunks(root, unit, chunks);
}

export function splitFastRootByLineBudget(root = null, unit = {}, maxLines = 1, ctx = {}) {
    if (!root || maxLines <= 1)
        return [];

    if (isFastPagedContainerRoot(root))
        return splitContainerRootByLineBudget(root, unit, maxLines, ctx);

    return splitTextRootByLineBudget(root, unit, maxLines, ctx);
}

export function splitPagedElementChildren(childNodes = [], unit = {}) {
    let first = true;
    return childNodes.map((child) => {
        let childHtml = '';
        if (child.nodeType === Node.TEXT_NODE) {
            childHtml = `<p class="reader-paragraph">${escapeHtmlText(String(child.textContent || '').trim())}</p>`;
        } else if (child.nodeType === Node.ELEMENT_NODE) {
            childHtml = child.outerHTML;
        }

        const childSectionId = (child.nodeType === Node.ELEMENT_NODE
            ? (child.id || ((child.querySelector && child.querySelector('[id]')) || {}).id || '')
            : '');

        const result = {
            html: childHtml,
            breakBefore: (first ? !!unit.breakBefore : false),
            sectionId: (childSectionId || (first ? String(unit.sectionId || '').trim() : '')),
        };
        first = false;
        return result;
    }).filter((item) => String(item.html || '').trim());
}

export function isPagedFootnoteParagraph(root, readerPageFootnotes) {
    return readerPageFootnotes.size > 0 && root.matches('p, blockquote')
        && (root.hasAttribute('data-reader-note-anchor')
            || Array.from(root.querySelectorAll('a[data-reader-target]')).some(link => readerPageFootnotes.has(link.dataset.readerTarget)));
}

export function measureElementContentInnerHeight(contentNode, getDeepestLastElement) {
    if (!contentNode || typeof window === 'undefined' || !window.getComputedStyle)
        return 0;

    const rootRect = contentNode.getBoundingClientRect();
    let maxBottom = Math.max(
        rootRect.top,
        rootRect.top + (contentNode.scrollHeight || 0),
        rootRect.top + (contentNode.offsetHeight || 0),
        rootRect.top + (contentNode.clientHeight || 0),
    );

    for (const node of Array.from(contentNode.querySelectorAll('*'))) {
        if (!node || typeof node.getBoundingClientRect !== 'function')
            continue;

        const rect = node.getBoundingClientRect();
        if (!rect || rect.height <= 0)
            continue;

        maxBottom = Math.max(maxBottom, rect.bottom);
    }

    const lastElement = getDeepestLastElement(contentNode);
    if (lastElement && typeof lastElement.getBoundingClientRect === 'function') {
        const lastRect = lastElement.getBoundingClientRect();
        if (lastRect && lastRect.height > 0) {
            const lastStyle = window.getComputedStyle(lastElement);
            const marginBottom = parseFloat(lastStyle.marginBottom || '0') || 0;
            maxBottom = Math.max(maxBottom, lastRect.bottom + Math.max(0, marginBottom));
        }
    }

    return Math.max(0, Math.ceil(maxBottom - rootRect.top));
}

export function measureContentInnerHeight(contentNode, getDeepestLastElement) {
    if (!contentNode || typeof window === 'undefined' || !window.getComputedStyle || typeof document.createRange !== 'function')
        return 0;

    const isMeasureNode = !!(contentNode.closest && contentNode.closest('.reader-page-sheet--measure'));
    if (isMeasureNode)
        return measureElementContentInnerHeight(contentNode, getDeepestLastElement);

    const rootRect = contentNode.getBoundingClientRect();
    let maxBottom = rootRect.top;

    const walker = document.createTreeWalker(
        contentNode,
        NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT,
        {
            acceptNode: (node) => {
                if (node.nodeType === Node.TEXT_NODE)
                    return (String(node.nodeValue || '').trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT);
                return NodeFilter.FILTER_ACCEPT;
            },
        },
    );

    let current = walker.currentNode;
    while (current) {
        let rects = [];
        if (current.nodeType === Node.TEXT_NODE) {
            const range = document.createRange();
            range.selectNodeContents(current);
            rects = Array.from(range.getClientRects());
            if (typeof range.detach === 'function')
                range.detach();
        } else if (typeof current.getClientRects === 'function') {
            rects = Array.from(current.getClientRects());
        }

        for (const rect of rects) {
            if (!rect || rect.height <= 0)
                continue;
            maxBottom = Math.max(maxBottom, rect.bottom);
        }

        current = walker.nextNode();
    }

    const lastElement = getDeepestLastElement(contentNode);
    if (lastElement && typeof lastElement.getBoundingClientRect === 'function') {
        const lastRect = lastElement.getBoundingClientRect();
        if (lastRect && lastRect.height > 0) {
            const lastStyle = window.getComputedStyle(lastElement);
            const marginBottom = parseFloat(lastStyle.marginBottom || '0') || 0;
            maxBottom = Math.max(maxBottom, lastRect.bottom + Math.max(0, marginBottom));
        }
    }

    return Math.max(0, Math.ceil(maxBottom - rootRect.top));
}
