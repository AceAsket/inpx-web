export function formatBookmarkDate(value = '') {
    const date = new Date(value);
    if (Number.isNaN(date.getTime()))
        return '';
    return date.toLocaleString('ru-RU', {
        day: '2-digit',
        month: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
    });
}

export function normalizeFontFamily(value = '') {
    const normalized = String(value || '').trim().toLowerCase();
    return ['serif', 'sans', 'mono', 'system'].includes(normalized) ? normalized : 'serif';
}

export function normalizePageSpacingValue(value, fallback = 0, max = 160) {
    const fallbackNumber = Number(fallback);
    const safeFallback = Math.max(0, Math.min(max, Math.round(Number.isFinite(fallbackNumber) ? fallbackNumber : 0)));
    const number = value != null ? Number(value) : safeFallback;
    return Math.max(0, Math.min(max, Math.round(Number.isFinite(number) ? number : safeFallback)));
}

export function layoutSignatureForPreferences(prefs = {}, isCompactLayout = false) {
    const preferenceValue = (key, fallback) => (prefs[key] != null ? prefs[key] : fallback);
    const verticalPadding = preferenceValue('pageVerticalPadding', 18);
    const horizontalPadding = preferenceValue('pageHorizontalPadding', 18);
    const outerGap = preferenceValue('pageOuterGap', 28);
    const outerInlineGap = isCompactLayout ? 6 : 18;
    return [
        prefs.readMode || 'scroll',
        prefs.pagedDirection || 'vertical',
        prefs.showPageFootnotes !== false,
        prefs.fontFamily || 'serif',
        prefs.fontSize || 18,
        prefs.contentWidth || 1040,
        prefs.contentWidthMode || 'viewport',
        prefs.pagedSpreadMode || 'single',
        prefs.dualPageGap || 28,
        preferenceValue('pagePaddingTop', verticalPadding),
        preferenceValue('pagePaddingBottom', verticalPadding),
        preferenceValue('pagePaddingLeft', horizontalPadding),
        preferenceValue('pagePaddingRight', horizontalPadding),
        preferenceValue('pageOuterGapTop', outerGap),
        preferenceValue('pageOuterGapBottom', outerGap),
        preferenceValue('pageOuterGapLeft', outerInlineGap),
        preferenceValue('pageOuterGapRight', outerInlineGap),
        prefs.lineHeight || 1.7,
        prefs.textAlign || 'justify',
        Boolean(prefs.hyphens),
        preferenceValue('letterSpacing', 0),
        preferenceValue('paragraphIndent', 0),
        preferenceValue('paragraphSpacing', 0.8),
    ].join('|');
}

export function mergeReaderDeviceProfiles(target = {}, base = {}, incoming = {}, deviceProfileKeys = []) {
    for (const key of deviceProfileKeys) {
        if (!incoming[key] || typeof incoming[key] !== 'object')
            continue;

        target[key] = Object.assign({}, base[key] || {}, incoming[key] || {});
    }
}

export function isReaderBackgroundPath(image) {
    // eslint-disable-next-line no-control-regex
    return /^\/(?!\/)(?:[^\\?#\x00-\x20]*\/)?reader-background\/[^/\\?#\x00-\x20]+\/[a-f0-9]{64}\.(?:png|jpg|gif|webp)$/.test(image);
}

export function readerProgressAfterReset(progress = null, resetAt = '', generation = 0) {
    if (!progress || typeof progress !== 'object')
        return null;

    const expectedGeneration = Math.max(0, parseInt(generation, 10) || 0);
    const progressGeneration = Math.max(0, parseInt(progress.generation, 10) || 0);
    if (expectedGeneration > 0)
        return (progressGeneration === expectedGeneration) ? progress : null;

    const resetTime = Date.parse(String(resetAt || '').trim());
    if (!Number.isFinite(resetTime))
        return progress;

    const progressTime = Date.parse(String(progress.updatedAt || '').trim());
    return (Number.isFinite(progressTime) && progressTime > resetTime) ? progress : null;
}

export function normalizeReaderProgress(progress = {}, fallbackGeneration = 0) {
    const percent = Number(progress && progress.percent);
    const sectionId = String((progress && progress.sectionId) || '').trim();
    const pageIndex = Number(progress && progress.pageIndex);
    const textOffset = Number(progress && progress.textOffset);
    const textSnippet = String((progress && progress.textSnippet) || '').trim().slice(0, 240);
    const updatedAt = String((progress && progress.updatedAt) || '').trim();
    const generation = Number(progress && progress.generation);
    return {
        percent: Number.isFinite(percent) ? Math.max(0, Math.min(1, percent)) : 0,
        sectionId,
        pageIndex: Number.isFinite(pageIndex) ? Math.max(0, Math.round(pageIndex)) : 0,
        textOffset: Number.isFinite(textOffset) ? Math.max(-1, Math.round(textOffset)) : -1,
        textSnippet,
        updatedAt,
        revision: Math.max(0, Math.floor(Number(progress && progress.revision) || 0)),
        generation: Number.isFinite(generation)
            ? Math.max(0, Math.round(generation))
            : Math.max(0, Math.round(Number(fallbackGeneration || 0) || 0)),
    };
}

export function hasReaderProgressPlace(progress = {}, fallbackGeneration = 0) {
    const normalized = normalizeReaderProgress(progress || {}, fallbackGeneration);
    return !!(
        normalized.pageIndex > 0
        || normalized.percent > 0.0001
        || normalized.sectionId
    );
}

export function mergeReaderProgress(primary = {}, secondary = {}, options = {}, fallbackGeneration = 0) {
    const first = normalizeReaderProgress(primary || {}, fallbackGeneration);
    const second = normalizeReaderProgress(secondary || {}, fallbackGeneration);
    const firstHasPlace = hasReaderProgressPlace(first, fallbackGeneration);
    const secondHasPlace = hasReaderProgressPlace(second, fallbackGeneration);
    if (secondHasPlace && !firstHasPlace)
        return second;
    if (firstHasPlace && !secondHasPlace)
        return first;

    const firstTime = Date.parse(first.updatedAt || '');
    const secondTime = Date.parse(second.updatedAt || '');
    if (
        options.preferSecondaryRecentForward
        && Number.isFinite(firstTime)
        && Number.isFinite(secondTime)
        && firstTime > secondTime
        && firstTime - secondTime < 120000
        && (
            second.pageIndex > first.pageIndex
            || second.percent > first.percent + 0.0001
        )
    )
        return second;

    if (Number.isFinite(firstTime) && Number.isFinite(secondTime) && firstTime !== secondTime)
        return (secondTime > firstTime ? second : first);

    if (Number.isFinite(secondTime) && !Number.isFinite(firstTime))
        return second;
    if (Number.isFinite(firstTime) && !Number.isFinite(secondTime))
        return first;

    if (Math.abs((second.percent || 0) - (first.percent || 0)) > 0.0001)
        return (second.percent > first.percent ? second : first);

    if (second.sectionId && !first.sectionId)
        return second;

    return first;
}

export function shouldUploadRestoredReaderProgress(serverProgress = {}, restoredProgress = {}, fallbackGeneration = 0) {
    const server = normalizeReaderProgress(serverProgress || {}, fallbackGeneration);
    const restored = normalizeReaderProgress(restoredProgress || {}, fallbackGeneration);
    if (!hasReaderProgressPlace(restored, fallbackGeneration))
        return false;

    const differs = (
        server.pageIndex !== restored.pageIndex
        || server.textOffset !== restored.textOffset
        || String(server.textSnippet || '') !== String(restored.textSnippet || '')
        || Math.abs((server.percent || 0) - (restored.percent || 0)) > 0.0001
        || String(server.sectionId || '') !== String(restored.sectionId || '')
    );
    if (!differs)
        return false;

    if (!hasReaderProgressPlace(server, fallbackGeneration))
        return true;

    const serverTime = Date.parse(server.updatedAt || '');
    const restoredTime = Date.parse(restored.updatedAt || '');
    if (Number.isFinite(restoredTime) && Number.isFinite(serverTime))
        return restoredTime >= serverTime;
    if (Number.isFinite(restoredTime) && !Number.isFinite(serverTime))
        return true;
    if (Number.isFinite(serverTime) && !Number.isFinite(restoredTime))
        return false;

    return (
        restored.pageIndex > server.pageIndex
        || restored.percent > server.percent + 0.0001
    );
}
