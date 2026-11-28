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

    return normalizeReaderImageAnchor(image.getAttribute('src') || image.currentSrc || image.src || '');
}

export function findReaderNodeByImageAnchor(root = null, imageAnchor = '') {
    if (!root || typeof root.querySelectorAll !== 'function')
        return null;

    const safeAnchor = String(imageAnchor || '').trim();
    if (!safeAnchor)
        return null;

    const images = Array.from(root.querySelectorAll('img'));
    const image = images.find((node) => normalizeReaderImageAnchor(node.getAttribute('src') || node.currentSrc || node.src || '') === safeAnchor);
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

    let found = false;
    let current = walker.nextNode();
    while (current && text.length < 260) {
        if (current === node) {
            found = true;
        } else if (found) {
            text += ` ${String(current.nodeValue || '')}`;
        }
        current = walker.nextNode();
    }

    const normalized = normalizeReaderSearchText(text);
    return normalized.length >= 12 ? normalized.slice(0, 180) : '';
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

export function findReaderTextPositionByDocumentSnippet(root = null, textSnippet = '') {
    if (!root || typeof document === 'undefined' || typeof document.createTreeWalker !== 'function')
        return null;

    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    const needles = [
        safeSnippet.slice(0, 160),
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
        safeSnippet.slice(0, 24),
    ].filter(value => value.length >= 24);
    if (!needles.length)
        return null;

    const fullText = getReaderRootSearchText(root);
    const needle = needles.find(value => fullText.includes(value));
    if (!needle)
        return null;

    const targetIndex = fullText.indexOf(needle);
    if (targetIndex < 0)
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
