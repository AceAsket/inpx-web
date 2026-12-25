/* global __webpack_public_path__, __INPX_PDF_PATH__ */

// Keep the PDF runtime and its worker local and lazy. DjVu never loads them.
async function pdfRuntime() {
    const base = new URL(__webpack_public_path__ + __INPX_PDF_PATH__ + '/', document.baseURI);
    const pdf = await import(/* webpackIgnore: true */ base.href + 'pdf.js');
    pdf.GlobalWorkerOptions.workerSrc = base.href + 'pdf.worker.js';
    return {pdf, base: base.href};
}

async function destination(doc, target) {
    const dest = typeof target === 'string' ? await doc.getDestination(target) : target;
    if (!dest?.length) return;
    const page = 1 + (Number.isInteger(dest[0]) ? dest[0] : await doc.getPageIndex(dest[0]));
    if (page >= 1 && page <= doc.numPages) return page;
}

// Only navigate to destinations in the current document. Do not execute PDF
// actions, open external URLs, submit forms or follow embedded file references.
async function pageLinks(doc, page, viewport, layer, cancel, jump) {
    const annotations = await page.getAnnotations({intent:'display'});
    if (cancel.aborted) return;
    for (const link of annotations.slice(0,1000)) {
        if (link.subtype !== 'Link' || !link.dest || !link.rect) continue;
        const [x,y] = viewport.convertToViewportPoint(link.rect[0],link.rect[1]);
        const [x2,y2] = viewport.convertToViewportPoint(link.rect[2],link.rect[3]);
        const button = document.createElement('button');
        button.className = 'scan-dest';
        button.type = 'button';
        button.setAttribute('aria-label','Перейти по ссылке в книге');
        Object.assign(button.style, {left:Math.min(x,x2)+'px',top:Math.min(y,y2)+'px',
            width:Math.abs(x2-x)+'px',height:Math.abs(y2-y)+'px'});
        button.onclick = async() => {
            const target = await destination(doc, link.dest).catch(() => null);
            if (target && !cancel.aborted) jump(target);
        };
        layer.append(button);
    }
}

async function outlineOf(doc, signal) {
    const rows = [];
    async function walk(items, depth) {
        for (const item of items || []) {
            if (signal.aborted || rows.length >= 4096 || depth > 16) return;
            try {
                const page = await destination(doc, item.dest);
                if (page) rows.push({title: item.title, depth, page});
            } catch { /* Skip broken destinations without losing the following chapters. */ }
            await walk(item.items, depth + 1);
        }
    }
    await walk(await doc.getOutline(), 0);
    return rows;
}

// Cache compressed DjVu pages, not decoded bitmaps. Keep memory bounded even
// while jumping between distant pages. Share pending requests with prefetch.
function pageCache(fetchPage) {
    const pages = new Map();
    return (number, edge) => {
        const key = number + ':' + edge;
        const previous = pages.get(key);
        if (previous) pages.delete(key);
        const request = previous || fetchPage(number, edge).catch(error => {
            if (pages.get(key) === request) pages.delete(key);
            throw error;
        });
        pages.set(key, request);
        if (pages.size > 4) pages.delete(pages.keys().next().value);
        return request;
    };
}

function positionText(canvas, layer, {width, height, boxes}) {
    if (!width || !height || !boxes?.length) return;
    const measure = document.createElement('canvas').getContext('2d');
    const sx = canvas.width / width, sy = canvas.height / height;
    const nodes = document.createDocumentFragment();
    for (const [x,y,w,h,word] of boxes) {
        if (!w || !h || x+w > width || y+h > height || !word) continue;
        const span = document.createElement('span');
        span.textContent = word;
        measure.font = h*sy + 'px sans-serif';
        const scale = w*sx / Math.max(1,measure.measureText(word).width);
        Object.assign(span.style, {left:x*sx+'px', top:y*sy+'px', font:measure.font,
            lineHeight:'1',transform:'scaleX('+scale+')'});
        nodes.append(span, document.createTextNode(' '));
    }
    layer.replaceChildren(nodes);
}

export async function openScan(api, uid, userId, signal, requestPassword) {
    const {url, headers} = api.readerHttpSource(uid, userId);
    const source = new URL(url, document.baseURI);
    if (source.origin !== location.origin) throw new Error('Адрес читалки должен принадлежать серверу библиотеки.');
    let version = '';
    async function request(query) {
        let response;
        for (let attempt = 0; attempt < 3; attempt++) {
            response = await fetch(source.href + '&scan=' + query + version, {
                headers, signal, cache: 'no-store', credentials: 'same-origin', redirect: 'error',
            });
            if (response.ok) return response;
            if (response.status !== 503 || attempt === 2) break;
            await response.body?.cancel();
            await api.waitForReaderImageRetry((attempt + 1) * 400, signal);
        }
        const data = await response.json().catch(() => null);
        if (response.status === 401) throw new Error('Сеанс завершён. Войдите в профиль заново.');
        if (response.status === 503) throw new Error('Сервер занят. Повторите попытку чуть позже.');
        throw new Error(data?.error || 'Сервер не смог открыть страницу.');
    }
    const meta = await (await request('info')).json();
    version = '&version=' + encodeURIComponent(meta.version);
    if (meta.format === 'djvu') {
        const fetchPage = pageCache(async(number, edge) => {
            const response = await request('page&page=' + number + '&edge=' + edge);
            return {blob:await response.blob(), hasText:response.headers.get('x-inpx-text-layer')==='1'};
        });
        const fetchText = pageCache(async number => (await request('text&page=' + number)).json());
        return {
            format: 'DjVu', pages: meta.pages, outline: Promise.resolve(meta.outline || []),
            prefetch: fetchPage,
            async text(number) { return (await fetchText(number)).text; },
            async draw(number, edge, canvas, layer, cancel) {
                const {blob,hasText} = await fetchPage(number, edge);
                cancel.throwIfAborted();
                const image = await createImageBitmap(blob);
                try {
                    cancel.throwIfAborted();
                    canvas.width = image.width;
                    canvas.height = image.height;
                    canvas.getContext('2d').drawImage(image, 0, 0);
                } finally { image.close(); }
                if (hasText) return async() => {
                    const data = await fetchText(number);
                    if (!cancel.aborted) positionText(canvas, layer, data);
                };
            },
        };
    }
    const {pdf, base} = await pdfRuntime();
    signal.throwIfAborted();
    const task = pdf.getDocument({
        url: source.href + '&scan=pdf' + version, httpHeaders: headers,
        disableStream: true, disableAutoFetch: true, rangeChunkSize: 256 * 1024,
        useWasm: false, isEvalSupported: false, enableXfa: false,
        cMapUrl: base + 'cmaps/', cMapPacked: true, standardFontDataUrl: base + 'standard_fonts/',
        wasmUrl: base + 'wasm/',
    });
    const dispose = () => task.destroy().catch(() => {});
    signal.addEventListener('abort', dispose, {once: true});
    task.onPassword = async(update, reason) => {
        const password = await requestPassword(reason === pdf.PasswordResponses.INCORRECT_PASSWORD);
        if (!signal.aborted) update(password ?? new Error('Ввод пароля отменён.'));
    };
    let doc;
    try { doc = await task.promise; }
    catch {
        dispose();
        throw new Error('Не удалось открыть PDF. Проверьте файл и доступ к библиотеке.');
    }
    return {
        format: 'PDF', pages: doc.numPages, outline: outlineOf(doc, signal).catch(() => []),
        prefetch: number => doc.getPage(number),
        async text(number) {
            const page = await doc.getPage(number);
            const content = await page.getTextContent();
            return content.items.map(i => i.str + (i.hasEOL ? '\n' : '')).join('');
        },
        async draw(number, edge, canvas, layer, cancel, jump) {
            const page = await doc.getPage(number);
            cancel.throwIfAborted();
            const unit = page.getViewport({scale: 1});
            const scale = edge / Math.max(unit.width, unit.height);
            const viewport = page.getViewport({scale});
            canvas.width = Math.max(1, Math.ceil(viewport.width));
            canvas.height = Math.max(1, Math.ceil(viewport.height));
            const render = page.render({canvas, viewport, annotationMode: pdf.AnnotationMode.ENABLE});
            const stop = () => render.cancel();
            cancel.addEventListener('abort', stop, {once: true});
            try { await render.promise; }
            finally { cancel.removeEventListener('abort', stop); }
            cancel.throwIfAborted();
            layer.style.setProperty('--total-scale-factor', String(scale * viewport.userUnit));
            const text = new pdf.TextLayer({textContentSource: page.streamTextContent(), container: layer, viewport});
            const stopText = () => text.cancel();
            cancel.addEventListener('abort', stopText, {once: true});
            try { await text.render(); }
            catch { layer.replaceChildren(); } // The scan is still usable without text.
            finally {
                cancel.removeEventListener('abort', stopText);
                page.cleanup();
            }
            cancel.throwIfAborted();
            // TextLayer lays out the unrotated page. Rotate text and links together.
            return () => pageLinks(doc, page, viewport.clone({rotation:0}), layer, cancel, jump);
        },
    };
}
