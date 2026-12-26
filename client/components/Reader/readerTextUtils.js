export function escapeRegExp(value = '') {
    return String(value || '').replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

export function stripHtml(html = '') {
    if (typeof document === 'undefined')
        return String(html || '');

    const template = document.createElement('template');
    template.innerHTML = String(html || '');
    return String(template.content.textContent || '');
}

export function normalizeReaderSearchText(text = '') {
    return String(text || '').replace(/\s+/g, ' ').trim();
}

// A position or a search can need the whole text before the idle job finishes.
// Both paths consume the same chunks, so offsets never refer to a partial index.
export function createDocumentSearchText(html, host = window) {
    let source = null;
    let result = null;
    let offset = 0;
    const parts = [];
    let cancel = null;

    function advance() {
        source ??= stripHtml(html);
        // Only break at whitespace. This also keeps surrogate pairs and
        // context-dependent lowercasing (e.g. final sigma) together.
        let end = offset + 128 * 1024;
        if (end < source.length) {
            const boundary = source.slice(end).search(/\s/);
            end = boundary < 0 ? source.length : end + boundary;
        }
        const part = normalizeReaderSearchText(source.slice(offset, end));
        if (part) parts.push(part.toLowerCase());
        offset = end + 1;
        if (offset >= source.length) {
            result = parts.join(' ');
            parts.length = 0;
            source = html = null;
        }
    }

    function stop() {
        cancel?.();
        cancel = null;
    }

    function schedule() {
        if (result !== null || cancel) return;
        const step = () => {
            cancel = null;
            advance();
            if (result !== null) return;
            queue();
        };
        function queue() {
            if (host.requestIdleCallback) {
                const id = host.requestIdleCallback(step, {timeout: 250});
                cancel = () => host.cancelIdleCallback(id);
            } else {
                const id = host.setTimeout(step, 16);
                cancel = () => host.clearTimeout(id);
            }
        }
        // Give the first visible page a paint before warming the search text.
        let frame = host.requestAnimationFrame(() => { frame = host.requestAnimationFrame(queue); });
        cancel = () => host.cancelAnimationFrame(frame);
    }

    return {
        usePlainText(root) {
            if (result === null && source === null) source = root.textContent || '';
        },
        schedule,
        stop,
        get() {
            stop();
            while (result === null) advance();
            return result;
        },
    };
}

export function escapeHtmlText(value = '') {
    return String(value || '')
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;')
        .replace(/"/g, '&quot;')
        .replace(/'/g, '&#39;');
}

export function isReaderHighlightContainerNode(node = null) {
    if (!node || !node.classList)
        return false;

    return [
        'reader-html',
        'reader-page-content',
        'reader-page-sheet',
        'reader-page-column-sheet',
    ].some(className => node.classList.contains(className));
}

export function getReaderNodeAnchorId(node = null) {
    if (!node || typeof node.getAttribute !== 'function')
        return '';

    return String(node.getAttribute('id') || node.getAttribute('name') || '').trim();
}

export function getReaderNodeTextSnippet(node = null) {
    if (!node)
        return '';

    const text = normalizeReaderSearchText(node.textContent || '');
    if (!text)
        return '';

    return text.slice(0, 180);
}

export function normalizeReaderImageAnchor(src = '') {
    const safeSrc = String(src || '').trim();
    if (!safeSrc)
        return '';

    let normalized = safeSrc;
    try {
        const url = new URL(safeSrc, window.location.href);
        normalized = `${url.pathname}${url.search || ''}`;
    } catch (e) {
        normalized = safeSrc;
    }

    return `image:${normalized}`.slice(0, 220);
}

export function getReaderNodeImageAnchor(node = null) {
    if (!node || typeof node.querySelector !== 'function')
        return '';

    const image = (String(node.tagName || '').toLowerCase() === 'img')
        ? node
        : node.querySelector('img');
    if (!image)
        return '';

    return image.getAttribute('data-reader-image-anchor')
        || normalizeReaderImageAnchor(image.getAttribute('src') || image.currentSrc || image.src || '');
}

export function findReaderNodeByImageAnchor(root = null, imageAnchor = '') {
    if (!root || typeof root.querySelectorAll !== 'function')
        return null;

    const safeAnchor = String(imageAnchor || '').trim();
    if (!safeAnchor)
        return null;

    const images = Array.from(root.querySelectorAll('img'));
    const image = images.find((node) => getReaderNodeImageAnchor(node) === safeAnchor);
    if (!image)
        return null;

    return image.closest('.reader-image-block, .reader-page-content, p, div') || image;
}

export function getReaderTextPositionFromPoint(x = 0, y = 0) {
    if (typeof document === 'undefined')
        return null;

    if (typeof document.caretPositionFromPoint === 'function') {
        const position = document.caretPositionFromPoint(x, y);
        if (position && position.offsetNode)
            return {
                node: position.offsetNode,
                offset: Math.max(0, Math.round(Number(position.offset || 0) || 0)),
            };
    }

    if (typeof document.caretRangeFromPoint === 'function') {
        const range = document.caretRangeFromPoint(x, y);
        if (range && range.startContainer)
            return {
                node: range.startContainer,
                offset: Math.max(0, Math.round(Number(range.startOffset || 0) || 0)),
            };
    }

    return null;
}

export function findTopLeftReaderTextPosition(root = null) {
    if (!root || typeof document === 'undefined' || typeof window === 'undefined' || typeof document.createTreeWalker !== 'function')
        return null;

    const rootRect = (typeof root.getBoundingClientRect === 'function' ? root.getBoundingClientRect() : null);
    if (!rootRect || rootRect.width <= 0 || rootRect.height <= 0)
        return null;

    const walker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
        {
            acceptNode: (node) => (
                normalizeReaderSearchText(node.nodeValue || '').length
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT
            ),
        },
    );
    let bestRect = null;
    let current = walker.nextNode();

    while (current) {
        const range = document.createRange();
        range.selectNodeContents(current);
        const rects = Array.from(range.getClientRects());
        if (typeof range.detach === 'function')
            range.detach();

        for (const rect of rects) {
            if (!rect || rect.width <= 0 || rect.height <= 0)
                continue;
            if (rect.bottom < rootRect.top || rect.top > rootRect.bottom)
                continue;
            if (rect.right < rootRect.left || rect.left > rootRect.right)
                continue;

            if (!bestRect || rect.top < bestRect.top || (Math.round(rect.top) === Math.round(bestRect.top) && rect.left < bestRect.left))
                bestRect = rect;
        }

        current = walker.nextNode();
    }

    if (!bestRect)
        return null;

    const points = [
        {x: bestRect.left + 1, y: bestRect.top + (bestRect.height / 2)},
        {x: bestRect.left + Math.min(12, Math.max(2, bestRect.width / 4)), y: bestRect.top + (bestRect.height / 2)},
        {x: rootRect.left + 2, y: bestRect.top + (bestRect.height / 2)},
    ];

    for (const point of points) {
        const position = getReaderTextPositionFromPoint(point.x, point.y);
        if (position && position.node && root.contains(position.node))
            return position;
    }

    return null;
}

const minTextSnippetLength = 12;

export function getReaderTextSnippetFromPosition(root = null, node = null, offset = 0) {
    if (!root || !node || node.nodeType !== Node.TEXT_NODE || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return '';

    let text = String(node.nodeValue || '').slice(Math.max(0, Math.min(String(node.nodeValue || '').length, Math.round(Number(offset || 0) || 0))));
    const walker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
        {
            acceptNode: (candidate) => (
                normalizeReaderSearchText(candidate.nodeValue || '').length
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT
            ),
        },
    );

    // A scroll event near the end of a book must not walk through every preceding chapter.
    walker.currentNode = node;
    while (text.length < 260 && walker.nextNode())
        text += ` ${walker.currentNode.nodeValue || ''}`;

    const normalized = normalizeReaderSearchText(text);
    return normalized.length >= minTextSnippetLength ? normalized.slice(0, 180) : '';
}

export function scrollLineHeight(root) {
    const style = getComputedStyle(root);
    return parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.2;
}

export function visibleScrollSnippet(scroller, root) {
    if (!root) return '';
    const top = scroller.getBoundingClientRect().top;
    const bounds = root.getBoundingClientRect();
    const line = scrollLineHeight(root);
    if (bounds.top > top + line || bounds.bottom < top) return '';
    // The left margin can contain a marker or a floating image. Probe the
    // same line further in only when the first hit misses the text.
    const range = document.createRange();
    for (const inset of [2, bounds.width / 4, bounds.width / 2]) {
        const hit = getReaderTextPositionFromPoint(bounds.left + inset, top + line / 2);
        if (!hit || hit.node.nodeType !== Node.TEXT_NODE || !root.contains(hit.node)) continue;
        const {node, offset} = hit;
        range.setStart(node, offset);
        range.collapse(true);
        const rect = range.getBoundingClientRect();
        if (!rect.height || rect.bottom <= top || rect.top > top + line) continue;
        // A fallback hit can be at the end of a short indented line.
        if (inset > 2 && offset > 0) {
            range.setStart(node, 0);
            range.collapse(true);
            if (range.getBoundingClientRect().top === rect.top)
                return getReaderTextSnippetFromPosition(root, node, 0);
        }
        const snippet = getReaderTextSnippetFromPosition(root, node, offset);
        if (snippet) return snippet;
    }
    return '';
}

export function findTopLeftReaderContentNode(root = null) {
    if (!root || typeof root.querySelectorAll !== 'function' || typeof window === 'undefined')
        return null;

    const nodes = [root].concat(Array.from(root.querySelectorAll('*')));
    let bestNode = null;
    let bestTop = Infinity;
    let bestLeft = Infinity;

    for (const node of nodes) {
        if (!node || typeof node.getBoundingClientRect !== 'function')
            continue;
        if (node === root)
            continue;
        if (isReaderHighlightContainerNode(node))
            continue;

        const rect = node.getBoundingClientRect();
        if (!rect || rect.width <= 0 || rect.height <= 0)
            continue;

        const hasId = !!getReaderNodeAnchorId(node);
        const text = normalizeReaderSearchText(node.textContent || '');
        const hasReadableText = text.length >= 12;
        const hasImage = !!(typeof node.querySelector === 'function' && node.querySelector('img'));
        if (!hasId && !hasReadableText && !hasImage)
            continue;

        const top = Math.round(rect.top);
        const left = Math.round(rect.left);
        if (top < bestTop || (top === bestTop && left < bestLeft)) {
            bestNode = node;
            bestTop = top;
            bestLeft = left;
        }
    }

    return bestNode;
}

export function mapNormalizedTextIndexToRawOffset(rawText = '', normalizedIndex = 0) {
    const raw = String(rawText || '');
    const targetIndex = Math.max(0, Math.round(Number(normalizedIndex || 0) || 0));
    let normalizedCount = 0;
    let inWhitespace = true;

    for (let index = 0; index < raw.length; index += 1) {
        const char = raw[index];
        if (/\s/.test(char)) {
            if (!inWhitespace) {
                if (normalizedCount >= targetIndex)
                    return index;
                normalizedCount += 1;
                inWhitespace = true;
            }
            continue;
        }

        if (normalizedCount >= targetIndex)
            return index;

        normalizedCount += 1;
        inWhitespace = false;
    }

    return raw.length;
}

export function getReaderRootSearchText(root = null) {
    if (!root || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return normalizeReaderSearchText(root && root.textContent ? root.textContent : '').toLowerCase();

    const parts = [];
    const walker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
        {
            acceptNode: (node) => (
                normalizeReaderSearchText(node.nodeValue || '').length
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT
            ),
        },
    );
    let current = walker.nextNode();
    while (current) {
        const text = normalizeReaderSearchText(current.nodeValue || '');
        if (text)
            parts.push(text);
        current = walker.nextNode();
    }

    return normalizeReaderSearchText(parts.join(' ')).toLowerCase();
}

export function getHtmlReaderSearchText(html = '', cache = null) {
    const key = String(html || '');
    if (!key)
        return '';
    if (cache) {
        const cached = cache.get(key);
        if (cached !== undefined)
            return cached;
    }

    let text;
    if (typeof document === 'undefined') {
        text = normalizeReaderSearchText(stripHtml(key)).toLowerCase();
    } else {
        const template = document.createElement('template');
        template.innerHTML = key;
        text = getReaderRootSearchText(template.content);
    }

    if (cache) {
        if (cache.size >= 256) {
            const oldest = cache.keys().next().value;
            if (oldest !== undefined)
                cache.delete(oldest);
        }
        cache.set(key, text);
    }
    return text;
}

export function pageHtmlContainsReaderSnippet(html = '', textSnippet = '', getHtmlSearchText = null) {
    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    if (!safeSnippet || safeSnippet.length < 24)
        return false;

    const needles = [
        safeSnippet.slice(0, 160),
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
        safeSnippet.slice(0, 24),
    ].filter(value => value.length >= 24);
    if (!needles.length)
        return false;

    const searchText = typeof getHtmlSearchText === 'function'
        ? getHtmlSearchText(html)
        : getHtmlReaderSearchText(html);
    return needles.some(needle => searchText.includes(needle));
}

export function findReaderNodeByTextSnippet(root = null, textSnippet = '') {
    if (!root || typeof root.querySelectorAll !== 'function')
        return null;

    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    if (!safeSnippet)
        return null;

    const needles = [
        safeSnippet.slice(0, 180),
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
    ].filter((value) => value.length >= 24);
    if (!needles.length)
        return null;

    const nodes = Array.from(root.querySelectorAll('*')).reverse();
    for (const node of nodes) {
        if (node === root || isReaderHighlightContainerNode(node))
            continue;

        const text = normalizeReaderSearchText(node.textContent || '').toLowerCase();
        if (text && needles.some((needle) => text.includes(needle)))
            return node;
    }

    return null;
}

export function findReaderTextPositionBySnippet(root = null, textSnippet = '') {
    if (!root || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return null;

    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    const needles = [
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
        safeSnippet.slice(0, 24),
    ].filter(value => value.length >= 24);
    if (!needles.length)
        return null;

    const walker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
        {
            acceptNode: (node) => (
                normalizeReaderSearchText(node.nodeValue || '').length
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT
            ),
        },
    );
    let current = walker.nextNode();
    while (current) {
        const rawText = String(current.nodeValue || '');
        const normalized = normalizeReaderSearchText(rawText).toLowerCase();
        if (normalized) {
            for (const needle of needles) {
                const normalizedIndex = normalized.indexOf(needle);
                if (normalizedIndex < 0)
                    continue;

                const offset = mapNormalizedTextIndexToRawOffset(rawText, normalizedIndex);
                return {node: current, offset};
            }
        }
        current = walker.nextNode();
    }

    return null;
}

export function findReaderTextPositionByDocumentSnippet(root = null, textSnippet = '', uniqueOnly = false) {
    if (!root || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return null;

    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    // Only the unique match path may use a complete 12–23 character snippet.
    // Never shorten a longer snippet below 24 characters to force a match.
    if (safeSnippet.length < (uniqueOnly ? minTextSnippetLength : 24)) return null;
    const needles = [
        safeSnippet.slice(0, 160),
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
        safeSnippet.slice(0, 24),
    ];

    const fullText = getReaderRootSearchText(root);
    const needle = needles.find(value => fullText.includes(value));
    if (!needle)
        return null;

    const targetIndex = fullText.indexOf(needle);
    if (targetIndex < 0 || (uniqueOnly && fullText.indexOf(needle, targetIndex + 1) !== -1))
        return null;

    const walker = document.createTreeWalker(
        root,
        NodeFilter.SHOW_TEXT,
        {
            acceptNode: (node) => (
                normalizeReaderSearchText(node.nodeValue || '').length
                    ? NodeFilter.FILTER_ACCEPT
                    : NodeFilter.FILTER_REJECT
            ),
        },
    );
    let normalizedOffset = 0;
    let current = walker.nextNode();

    while (current) {
        const rawText = String(current.nodeValue || '');
        const nodeText = normalizeReaderSearchText(rawText).toLowerCase();
        if (!nodeText) {
            current = walker.nextNode();
            continue;
        }

        const nodeStart = normalizedOffset;
        const nodeEnd = nodeStart + nodeText.length;
        if (targetIndex <= nodeEnd) {
            const localIndex = Math.max(0, targetIndex - nodeStart);
            return {
                node: current,
                offset: mapNormalizedTextIndexToRawOffset(rawText, localIndex),
            };
        }

        normalizedOffset = nodeEnd + 1;
        current = walker.nextNode();
    }

    return null;
}

export function trimReaderNodeTextBeforeSnippet(node = null, textSnippet = '') {
    if (!node)
        return;

    const needles = [
        String(textSnippet || '').slice(0, 120),
        String(textSnippet || '').slice(0, 80),
        String(textSnippet || '').slice(0, 48),
        String(textSnippet || '').slice(0, 24),
    ].filter(value => value.length >= 24);
    if (!needles.length)
        return;

    const rawText = String(node.textContent || '');
    const normalizedRaw = normalizeReaderSearchText(rawText).toLowerCase();
    const needle = needles.find(value => normalizedRaw.includes(value));
    if (!needle)
        return;

    const rawNeedle = String(needle || '').slice(0, 24);
    const directIndex = rawText.toLowerCase().indexOf(rawNeedle);
    if (directIndex >= 0) {
        node.textContent = rawText.slice(directIndex);
        return;
    }

    const words = rawNeedle.split(/\s+/).filter(Boolean);
    const firstWord = words[0] || '';
    if (!firstWord)
        return;

    const wordIndex = rawText.toLowerCase().indexOf(firstWord);
    if (wordIndex >= 0)
        node.textContent = rawText.slice(wordIndex);
}

export function removeReaderContentBeforeNode(root = null, target = null) {
    if (!root || !target)
        return;

    let node = target;
    while (node && node !== root) {
        let sibling = node.previousSibling;
        while (sibling) {
            const previous = sibling.previousSibling;
            if (sibling.parentNode)
                sibling.parentNode.removeChild(sibling);
            sibling = previous;
        }
        node = node.parentNode;
    }
}

export function trimPagedPageHtmlBeforeSnippet(html = '', textSnippet = '') {
    const safeHtml = String(html || '');
    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    if (!safeHtml || safeSnippet.length < 24 || typeof document === 'undefined')
        return '';

    const host = document.createElement('div');
    host.innerHTML = safeHtml;
    const target = findReaderNodeByTextSnippet(host, safeSnippet);
    const textPosition = findReaderTextPositionBySnippet(host, safeSnippet)
        || findReaderTextPositionByDocumentSnippet(host, safeSnippet);
    if (!target && !textPosition)
        return '';

    const trimNode = (textPosition && textPosition.node) || target;
    if (textPosition && textPosition.node) {
        textPosition.node.nodeValue = String(textPosition.node.nodeValue || '').slice(textPosition.offset);
    } else {
        trimReaderNodeTextBeforeSnippet(target, safeSnippet);
    }
    removeReaderContentBeforeNode(host, trimNode);
    return host.innerHTML || '';
}

function decodeBase64Prefix(base64, maxBytes) {
    if (typeof base64 !== 'string' || !base64)
        return null;

    const maxChars = Math.ceil(maxBytes / 3) * 4;
    let slice = base64.slice(0, maxChars);
    if (/\s/.test(slice)) {
        let collected = '';
        let pos = 0;
        while (collected.length < maxChars && pos < base64.length) {
            const next = Math.min(base64.length, pos + Math.max(maxChars - collected.length, 64) * 2);
            collected += base64.slice(pos, next).replace(/\s+/g, '');
            pos = next;
        }
        slice = collected;
    }

    let chunk;
    if (slice.length > maxChars) {
        chunk = slice.slice(0, maxChars);
    } else {
        const rem = slice.length % 4;
        if (rem === 1)
            return null;
        chunk = rem ? `${slice}${'='.repeat(4 - rem)}` : slice;
    }
    if (!chunk)
        return null;

    try {
        if (typeof atob === 'function') {
            const binary = atob(chunk);
            const bytes = new Uint8Array(binary.length);
            for (let i = 0; i < binary.length; i++)
                bytes[i] = binary.charCodeAt(i);
            return bytes;
        }
        if (typeof Buffer !== 'undefined')
            return new Uint8Array(Buffer.from(chunk, 'base64'));
    } catch {
        return null;
    }
    return null;
}

function isValidImageDimensions(width, height) {
    return Number.isInteger(width) && Number.isInteger(height)
        && width > 0 && height > 0
        && width <= 100000 && height <= 100000;
}

function parsePngDimensions(bytes) {
    if (!bytes || bytes.length < 24)
        return null;
    if (
        bytes[0] !== 0x89 || bytes[1] !== 0x50 || bytes[2] !== 0x4E || bytes[3] !== 0x47
        || bytes[4] !== 0x0D || bytes[5] !== 0x0A || bytes[6] !== 0x1A || bytes[7] !== 0x0A
    )
        return null;
    if (bytes[12] !== 0x49 || bytes[13] !== 0x48 || bytes[14] !== 0x44 || bytes[15] !== 0x52)
        return null;

    const width = ((bytes[16] << 24) | (bytes[17] << 16) | (bytes[18] << 8) | bytes[19]) >>> 0;
    const height = ((bytes[20] << 24) | (bytes[21] << 16) | (bytes[22] << 8) | bytes[23]) >>> 0;
    return isValidImageDimensions(width, height) ? {width, height} : null;
}

function parseGifDimensions(bytes) {
    if (!bytes || bytes.length < 10)
        return null;
    if (
        bytes[0] !== 0x47 || bytes[1] !== 0x49 || bytes[2] !== 0x46 || bytes[3] !== 0x38
        || (bytes[4] !== 0x37 && bytes[4] !== 0x39) || bytes[5] !== 0x61
    )
        return null;

    const width = bytes[6] | (bytes[7] << 8);
    const height = bytes[8] | (bytes[9] << 8);
    return isValidImageDimensions(width, height) ? {width, height} : null;
}

function parseWebpDimensions(bytes) {
    if (!bytes || bytes.length < 25)
        return null;
    if (
        bytes[0] !== 0x52 || bytes[1] !== 0x49 || bytes[2] !== 0x46 || bytes[3] !== 0x46
        || bytes[8] !== 0x57 || bytes[9] !== 0x45 || bytes[10] !== 0x42 || bytes[11] !== 0x50
    )
        return null;

    // VP8X (extended WebP)
    if (bytes[12] === 0x56 && bytes[13] === 0x50 && bytes[14] === 0x38 && bytes[15] === 0x58) {
        if (bytes.length < 30)
            return null;
        const width = (bytes[24] | (bytes[25] << 8) | (bytes[26] << 16)) + 1;
        const height = (bytes[27] | (bytes[28] << 8) | (bytes[29] << 16)) + 1;
        return isValidImageDimensions(width, height) ? {width, height} : null;
    }

    // VP8L (lossless WebP)
    if (bytes[12] === 0x56 && bytes[13] === 0x50 && bytes[14] === 0x38 && bytes[15] === 0x4C) {
        if (bytes[20] !== 0x2F)
            return null;
        const b0 = bytes[21];
        const b1 = bytes[22];
        const b2 = bytes[23];
        const b3 = bytes[24];
        const width = (b0 | ((b1 & 0x3F) << 8)) + 1;
        const height = (((b1 & 0xC0) >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10)) + 1;
        return isValidImageDimensions(width, height) ? {width, height} : null;
    }

    // VP8  (lossy WebP)
    if (bytes[12] === 0x56 && bytes[13] === 0x50 && bytes[14] === 0x38 && bytes[15] === 0x20) {
        if (bytes.length < 30 || (bytes[20] & 0x01) !== 0)
            return null;
        if (bytes[23] !== 0x9D || bytes[24] !== 0x01 || bytes[25] !== 0x2A)
            return null;
        const width = (bytes[26] | (bytes[27] << 8)) & 0x3FFF;
        const height = (bytes[28] | (bytes[29] << 8)) & 0x3FFF;
        return isValidImageDimensions(width, height) ? {width, height} : null;
    }

    return null;
}

function readExifOrientation(bytes, start, end) {
    if (end - start < 14)
        return 0;
    if (
        bytes[start] !== 0x45 || bytes[start + 1] !== 0x78 || bytes[start + 2] !== 0x69
        || bytes[start + 3] !== 0x66 || bytes[start + 4] !== 0x00 || bytes[start + 5] !== 0x00
    )
        return 0;

    const tiff = start + 6;
    let littleEndian;
    if (bytes[tiff] === 0x49 && bytes[tiff + 1] === 0x49)
        littleEndian = true;
    else if (bytes[tiff] === 0x4D && bytes[tiff + 1] === 0x4D)
        littleEndian = false;
    else
        return 0;

    const u16 = (off) => (littleEndian
        ? (bytes[off] | (bytes[off + 1] << 8))
        : ((bytes[off] << 8) | bytes[off + 1]));
    const u32 = (off) => (littleEndian
        ? ((bytes[off] | (bytes[off + 1] << 8) | (bytes[off + 2] << 16) | (bytes[off + 3] << 24)) >>> 0)
        : (((bytes[off] << 24) | (bytes[off + 1] << 16) | (bytes[off + 2] << 8) | bytes[off + 3]) >>> 0));

    if (u16(tiff + 2) !== 42)
        return 0;
    const ifd0 = tiff + u32(tiff + 4);
    if (ifd0 < tiff || ifd0 + 2 > end)
        return 0;
    const entryCount = Math.min(u16(ifd0), 128);
    for (let i = 0; i < entryCount; i++) {
        const entry = ifd0 + 2 + i * 12;
        if (entry + 12 > end)
            break;
        if (u16(entry) === 0x0112)
            return u16(entry + 8);
    }
    return 0;
}

function parseJpegDimensions(bytes) {
    if (!bytes || bytes.length < 4 || bytes[0] !== 0xFF || bytes[1] !== 0xD8)
        return null;

    let offset = 2;
    let exifOrientation = 0;
    while (offset < bytes.length) {
        if (bytes[offset] !== 0xFF)
            return null;
        while (offset < bytes.length && bytes[offset] === 0xFF)
            offset++;
        if (offset >= bytes.length)
            return null;

        const marker = bytes[offset++];
        if (marker === 0x00 || marker === 0x01 || marker === 0xD8 || (marker >= 0xD0 && marker <= 0xD7))
            continue;
        if (marker === 0xD9 || marker === 0xDA)
            return null;
        if (offset + 2 > bytes.length)
            return null;

        const segLen = (bytes[offset] << 8) | bytes[offset + 1];
        if (segLen < 2)
            return null;

        if (marker >= 0xC0 && marker <= 0xCF && marker !== 0xC4 && marker !== 0xC8 && marker !== 0xCC) {
            if (segLen < 7 || offset + 7 > bytes.length)
                return null;
            const height = (bytes[offset + 3] << 8) | bytes[offset + 4];
            const width = (bytes[offset + 5] << 8) | bytes[offset + 6];
            if (!isValidImageDimensions(width, height))
                return null;
            return exifOrientation >= 5 && exifOrientation <= 8
                ? {width: height, height: width}
                : {width, height};
        }

        if (marker === 0xE1 && !exifOrientation && offset + segLen <= bytes.length)
            exifOrientation = readExifOrientation(bytes, offset + 2, offset + segLen);

        offset += segLen;
    }

    return null;
}

export function canUseReaderImageHeaderParser() {
    if (typeof Image === 'undefined')
        return true;
    try {
        return /\[native code\]/.test(Function.prototype.toString.call(Image));
    } catch {
        return false;
    }
}

export function parseDataUrlImageDimensions(src = '') {
    if (typeof src !== 'string')
        return null;
    const match = /^data:image\/(png|jpe?g|gif|webp)(?:;[^,]*)?;base64,/i.exec(src);
    if (!match)
        return null;

    const base64 = src.slice(match[0].length);
    if (!base64)
        return null;

    const head = decodeBase64Prefix(base64, 64);
    if (!head || head.length < 4)
        return null;

    if (head[0] === 0x89 && head[1] === 0x50 && head[2] === 0x4E && head[3] === 0x47)
        return parsePngDimensions(head);
    if (head[0] === 0x47 && head[1] === 0x49 && head[2] === 0x46 && head[3] === 0x38)
        return parseGifDimensions(head);
    if (head[0] === 0x52 && head[1] === 0x49 && head[2] === 0x46 && head[3] === 0x46)
        return parseWebpDimensions(head);
    if (head[0] === 0xFF && head[1] === 0xD8) {
        const first = decodeBase64Prefix(base64, 4096);
        const parsed = parseJpegDimensions(first);
        if (parsed)
            return parsed;
        if (base64.length > Math.ceil(4096 / 3) * 4)
            return parseJpegDimensions(decodeBase64Prefix(base64, 65536));
    }
    return null;
}
