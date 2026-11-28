import {escapeRegExp, normalizeReaderSearchText, stripHtml} from './readerTextUtils';

export function highlightHtmlMatches(html = '', query = '') {
    const safeQuery = String(query || '').trim();
    if (!safeQuery || typeof document === 'undefined')
        return html;

    const host = document.createElement('div');
    host.innerHTML = String(html || '');
    const pattern = new RegExp(escapeRegExp(safeQuery), 'gi');
    const walker = document.createTreeWalker(host, NodeFilter.SHOW_TEXT);
    const textNodes = [];

    while (walker.nextNode())
        textNodes.push(walker.currentNode);

    for (const textNode of textNodes) {
        const value = String(textNode.nodeValue || '');
        if (!value.trim() || !pattern.test(value))
            continue;

        pattern.lastIndex = 0;
        const fragment = document.createDocumentFragment();
        let lastIndex = 0;
        let match = pattern.exec(value);
        while (match) {
            const matchText = match[0];
            const matchIndex = match.index;
            if (matchIndex > lastIndex)
                fragment.appendChild(document.createTextNode(value.slice(lastIndex, matchIndex)));

            const mark = document.createElement('mark');
            mark.className = 'reader-search-hit';
            mark.textContent = matchText;
            fragment.appendChild(mark);
            lastIndex = matchIndex + matchText.length;
            match = pattern.exec(value);
        }

        if (lastIndex < value.length)
            fragment.appendChild(document.createTextNode(value.slice(lastIndex)));

        if (textNode.parentNode)
            textNode.parentNode.replaceChild(fragment, textNode);
    }

    return host.innerHTML;
}

export function findPagedSearchMatches(pagedPages = [], query = '') {
    const safeQuery = String(query || '').trim().toLowerCase();
    if (!safeQuery || !Array.isArray(pagedPages) || !pagedPages.length)
        return [];

    const results = [];
    for (let index = 0; index < pagedPages.length; index += 1) {
        const page = pagedPages[index] || {};
        const text = stripHtml(page.html || '').toLowerCase();
        if (text.includes(safeQuery))
            results.push({pageIndex: index});
    }
    return results;
}

export function getPagedTextOffsetForSnippet({
    textSnippet = '',
    pageIndex = 0,
    pagedPages = [],
    getDocumentSearchText,
    getPageSearchText,
}) {
    const safeSnippet = normalizeReaderSearchText(textSnippet).toLowerCase();
    if (!safeSnippet || !pagedPages.length)
        return -1;

    const safePageIndex = Math.max(0, Math.min(pagedPages.length - 1, Math.round(Number(pageIndex || 0) || 0)));
    const needles = [
        safeSnippet.slice(0, 180),
        safeSnippet.slice(0, 120),
        safeSnippet.slice(0, 80),
        safeSnippet.slice(0, 48),
        safeSnippet.slice(0, 24),
    ].filter((value) => value.length >= 12);
    if (!needles.length)
        return -1;

    const documentText = getDocumentSearchText();
    for (const needle of needles) {
        const documentOffset = documentText.indexOf(needle);
        if (documentOffset >= 0)
            return documentOffset;
    }

    let offset = 0;
    for (let index = 0; index < safePageIndex; index += 1)
        offset += getPageSearchText(index).length + 1;

    const pageText = getPageSearchText(safePageIndex);
    for (const needle of needles) {
        const localOffset = pageText.indexOf(needle);
        if (localOffset >= 0)
            return offset + localOffset;
    }

    return offset;
}

export function getPagedPageDocumentStartOffsets({
    pagedPages = [],
    getDocumentSearchText,
    getPageSearchText,
}) {
    const documentText = getDocumentSearchText();
    if (!documentText || !pagedPages.length)
        return [];

    const starts = [];
    let searchFrom = 0;
    let estimatedOffset = 0;
    for (let index = 0; index < pagedPages.length; index += 1) {
        const pageText = getPageSearchText(index);
        if (!pageText) {
            starts.push(starts.length ? starts[starts.length - 1] : estimatedOffset);
            continue;
        }

        const needles = [
            pageText.slice(0, 160),
            pageText.slice(0, 100),
            pageText.slice(0, 60),
            pageText.slice(0, 32),
        ].filter(value => value.length >= 12);

        let foundAt = -1;
        for (const needle of needles) {
            foundAt = documentText.indexOf(needle, Math.max(0, searchFrom - 12));
            if (foundAt >= 0)
                break;
        }

        if (foundAt < 0)
            foundAt = Math.max(searchFrom, estimatedOffset);

        starts.push(foundAt);
        searchFrom = foundAt + 1;
        estimatedOffset = Math.max(estimatedOffset, foundAt + pageText.length + 1);
    }

    return starts;
}

export function findPagedPageIndexByTextOffset({
    textOffset = -1,
    pagedPages = [],
    getDocumentSearchText,
    getPageSearchText,
    findByTextSnippet,
}) {
    const targetOffset = Math.max(0, Math.round(Number(textOffset)));
    if (!Number.isFinite(targetOffset) || !pagedPages.length)
        return -1;

    const documentText = getDocumentSearchText();
    if (documentText) {
        const targetSnippet = documentText.slice(targetOffset, targetOffset + 80);
        const pageIndex = findByTextSnippet(targetSnippet);
        if (pageIndex >= 0)
            return pageIndex;
    }

    let offset = 0;
    for (let index = 0; index < pagedPages.length; index += 1) {
        const pageText = getPageSearchText(index);
        const nextOffset = offset + pageText.length + 1;
        if (targetOffset < nextOffset)
            return index;
        offset = nextOffset;
    }

    return pagedPages.length - 1;
}

export function findPagedPageIndexByPageStartOffset({
    textOffset = -1,
    pagedPages = [],
    getDocumentSearchText,
    getPageSearchText,
}) {
    const targetOffset = Math.max(0, Math.round(Number(textOffset)));
    if (!Number.isFinite(targetOffset) || !pagedPages.length)
        return -1;

    const pageStarts = getPagedPageDocumentStartOffsets({pagedPages, getDocumentSearchText, getPageSearchText});
    if (pageStarts.length) {
        let bestIndex = 0;
        let bestDistance = Infinity;
        for (let index = 0; index < pageStarts.length; index += 1) {
            const start = Number(pageStarts[index]);
            if (!Number.isFinite(start) || start < 0)
                continue;

            const distance = Math.abs(targetOffset - start);
            if (distance < bestDistance) {
                bestIndex = index;
                bestDistance = distance;
            }

            if (start > targetOffset && distance > bestDistance)
                break;
        }
        return bestIndex;
    }

    let offset = 0;
    let bestIndex = 0;
    let bestDistance = Math.abs(targetOffset);

    for (let index = 0; index < pagedPages.length; index += 1) {
        const pageText = getPageSearchText(index);
        const distance = Math.abs(targetOffset - offset);
        if (offset <= targetOffset && distance <= bestDistance) {
            bestIndex = index;
            bestDistance = distance;
        }

        const nextOffset = offset + pageText.length + 1;
        if (nextOffset > targetOffset)
            break;
        offset = nextOffset;
    }

    return bestIndex;
}

export function findPagedPageIndexByAnchorText({
    id = '',
    readerHtml = '',
    pagedPages = [],
    escapeCssId,
}) {
    const safeId = String(id || '').trim();
    if (!safeId || typeof document === 'undefined')
        return -1;

    const sourceHost = document.createElement('div');
    sourceHost.innerHTML = readerHtml || '';
    const target = sourceHost.querySelector(`#${escapeCssId(safeId)}`)
        || Array.from(sourceHost.querySelectorAll('[name]')).find((node) => node.getAttribute('name') === safeId);
    if (!target)
        return -1;

    const targetText = normalizeReaderSearchText(target.textContent || '');
    if (!targetText)
        return -1;

    const textNeedles = [
        targetText.slice(0, 180),
        targetText.slice(0, 120),
        targetText.slice(0, 80),
    ].map((value) => String(value || '').trim()).filter((value) => value.length >= 24);
    if (!textNeedles.length)
        return -1;

    const pageHost = document.createElement('div');
    for (let index = 0; index < pagedPages.length; index += 1) {
        pageHost.innerHTML = String((pagedPages[index] && pagedPages[index].html) || '');
        const pageText = normalizeReaderSearchText(pageHost.textContent || '');
        if (textNeedles.some((needle) => pageText.includes(needle)))
            return index;
    }

    return -1;
}
