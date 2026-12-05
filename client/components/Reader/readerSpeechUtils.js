const speechAnchor = require('../../../shared/SpeechAnchor');
const visibleTextAnchor = require('../../../shared/VisibleTextAnchor');

const speechPageLocations = new WeakMap();

export function captureSpeechListenAnchor({isPagedMode, capturePagedAnchor, pagedPages, getPageSearchText, scroller}) {
    if (isPagedMode) {
        const anchor = capturePagedAnchor();
        if (!anchor)
            return null;
        anchor.sourceOffset = pagedPages.slice(0, anchor.pageIndex)
            .reduce((sum, _page, index) => sum + speechAnchor.key(getPageSearchText(index)).length, 0);
        return anchor;
    }

    return visibleTextAnchor.capture(scroller);
}

export function locateSpeechPageForRead({pagedPages, getPageSearchText, anchor}) {
    return speechAnchor.locate(pagedPages.map((_page, index) => ({text: getPageSearchText(index)})), anchor);
}

export function locateSpeechPageCached({pagedPages, getPageSearchText, anchor}) {
    let locate = speechPageLocations.get(pagedPages);
    if (!locate) {
        locate = speechAnchor.createLocator(pagedPages.map((_page, index) => ({text: getPageSearchText(index)})));
        speechPageLocations.set(pagedPages, locate);
    }
    return locate(anchor).index;
}

export function scrollScrollerToSpeechAnchor(scroller, anchor) {
    const target = visibleTextAnchor.find(scroller, anchor);
    if (!target)
        return false;

    scroller.scrollTop = Math.max(0, scroller.scrollTop + target.getBoundingClientRect().top - scroller.getBoundingClientRect().top - 8);
    return true;
}

export function followSpeechInScrollViewport(scroller, anchor) {
    const phrase = visibleTextAnchor.findTextRect(scroller, anchor);
    if (!phrase)
        return false;

    const bounds = scroller.getBoundingClientRect();
    if (phrase.top >= bounds.top + 4 && phrase.bottom <= bounds.bottom - 4)
        return false;

    scroller.scrollTop = Math.max(0, scroller.scrollTop + phrase.top - bounds.top - 24);
    return true;
}
