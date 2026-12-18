const profileGenres = require('../../../shared/ProfileGenreFilter');
const acquisition = require('./AcquisitionLinks');
const {bookRecord} = require('./JsonFeed');
const {year, listTimeoutMs} = require('../../../shared/BookPreview');

const pageSize = 20;

function isAtom(config) {
    return Boolean(config) && config.opdsVersion !== 2;
}

// The underlying read can be shared with a book card or a second client.
// Stop waiting for this page only, leaving the shared cache entry intact.
async function previewUntil(read, socket, remaining) {
    let timer, closed;
    const stop = new Promise(resolve => {
        closed = () => resolve(null);
        timer = setTimeout(closed, remaining);
        socket?.once('close', closed);
    });
    try {
        return await Promise.race([read(), stop]);
    } finally {
        clearTimeout(timer);
        socket?.off('close', closed);
    }
}

async function prepare(content, req, page) {
    let entries = content.entry;
    const links = [...(content.link || page.baseLinks(req))];
    if (['author', 'series', 'title', 'reading-progress'].includes(page.id) && entries.length > pageSize) {
        const current = Math.max(1, Number.parseInt(req.query.page, 10) || 1);
        const more = current * pageSize < entries.length;
        entries = entries.slice((current - 1) * pageSize, current * pageSize);
        for (const [show, number, rel, title] of [
            [current > 1, current - 1, 'previous', '[Предыдущая страница]'],
            [more, current + 1, 'next', '[Следующая страница]'],
        ]) {
            if (!show) continue;
            const href = page.scopedHref(req.originalUrl, req, {page:number});
            links.push(page.navLink({href, hrefAsIs:true, rel}));
            if (page.needsPageEntries(req))
                entries.push(page.makeEntry({id:rel, title, link:page.navLink({href, hrefAsIs:true})}));
        }
    }

    const restriction = await page.getRestriction(req);
    const {genreMap} = await page.getGenres(restriction);
    let load = page.config?.opds?.listAnnotations !== false && !page.webWorker.remoteLib
        && typeof page.webWorker.getBookPreview === 'function';
    const deadline = load ? performance.now() + listTimeoutMs(page.config?.opds?.listAnnotationsTimeoutMs) : 0;
    const result = [];
    for (const entry of entries) {
        const book = entry[bookRecord];
        if (!book) {
            result.push(entry);
            continue;
        }
        if (!profileGenres.allowsBook(restriction, book)) continue;
        let annotation = '';
        let issued = year(book.publishedYear) || year(book.year);
        const remaining = load ? deadline - performance.now() : 0;
        if (load && /^(fb2|epub)$/i.test(book.ext) && !(req.socket?.destroyed ?? req.destroyed) && remaining > 0) {
            try {
                const response = await previewUntil(() => page.webWorker.getBookPreview(entry.id, restriction),
                    req.socket, remaining);
                if (response) {
                    annotation = response.bookPreview.annotation;
                    issued = year(response.bookPreview.publishedYear) || issued;
                } else load = false;
            } catch (error) {
                if (!['INPX_RESOURCE_IO_QUEUE_FULL', 'INPX_PREVIEW_TIMEOUT', 'ETIMEDOUT'].includes(error.code)) throw error;
                load = false;
            }
        }
        const details = issued ? ['Год: ' + issued] : [annotation];
        if (book.series) {
            const volume = Number(book.serno) > 0 ? ' · Том ' + book.serno : '';
            details.push('Серия: ' + book.series + volume);
        }
        if (issued) details.push(annotation);
        if (page.id === 'reading-list') details.push(book._readingListRead ? 'Прочитано' : 'Не прочитано');
        if (page.id === 'reading-progress') {
            details.push(Math.round(100 * Math.max(0, Math.min(1, Number(book.percent) || 0))) + '%');
            if (book.hidden) details.push('Скрыто');
        }
        const text = details.filter(Boolean).join('\n\n');
        const download = acquisition.forBook({...book, _uid:entry.id}, page.config, req.opdsUser);
        const cover = acquisition.coverForBook(entry.id, page.config, req.opdsUser);
        const item = {...entry, link:[...entry.link, ...download.map(link => page.downLink(link)), page.imgLink({href:cover})]};
        if (text) item.content = {'*ATTRS':{type:'text'}, '*TEXT':page.escape(text)};
        if (issued) item['dc:issued'] = issued;
        if (book.author) item.author = page.authorNames(book.author).map(name => ({name:page.escape(name)}));
        if (book.lang) item['dc:language'] = page.escape(book.lang);
        item.category = String(book.genre || '').split(',').map(code => genreMap.get(code)).filter(Boolean)
            .map(label => ({'*ATTRS':{term:page.escape(label), label:page.escape(label)}}));
        result.push(item);
    }
    return {...content, entry:result, link:links};
}

module.exports = {isAtom, pageSize, prepare};
