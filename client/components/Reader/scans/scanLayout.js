export function spread(page, count, paired, cover) {
    if (!paired || (cover && page === 1)) return [page];
    const left = page - ((page + Number(!cover)) % 2);
    return left < count ? [left, left + 1] : [left];
}

// Estimate borders from a small sample. Leave a safety margin and ignore
// nearly empty sheets and pages with a coloured background.
export function contentBox(canvas) {
    const sample = document.createElement('canvas');
    const scale = 400 / Math.max(canvas.width, canvas.height);
    const w = sample.width = Math.max(1, Math.round(canvas.width * scale));
    const h = sample.height = Math.max(1, Math.round(canvas.height * scale));
    const context = sample.getContext('2d');
    context.drawImage(canvas, 0, 0, w, h);
    const pixels = context.getImageData(0, 0, w, h).data;
    let left = w, top = h, right = 0, bottom = 0;
    for (let y = 0; y < h; y++) {
        for (let x = 0; x < w; x++) {
            const i = (y * w + x) * 4;
            if (pixels[i] + pixels[i + 1] + pixels[i + 2] > 655) continue;
            left = Math.min(left, x); right = Math.max(right, x);
            top = Math.min(top, y); bottom = Math.max(bottom, y);
        }
    }
    if (right - left < w * .35 || bottom - top < h * .35) return null;
    return {
        x: Math.max(0, left - 5) / w, y: Math.max(0, top - 5) / h,
        right: Math.min(w, right + 6) / w, bottom: Math.min(h, bottom + 6) / h,
    };
}

export function layout(sheets, viewport, options) {
    const sideways = options.rotation % 180 !== 0;
    const boxes = sheets.map(sheet => {
        const {width: w, height: h} = sheet.canvas;
        const box = options.crop && sheet.crop || {x: 0, y: 0, right: 1, bottom: 1};
        const width = (box.right - box.x) * w, height = (box.bottom - box.y) * h;
        return {width: sideways ? height : width, height: sideways ? width : height,
            x: (box.x + box.right) * w / 2, y: (box.y + box.bottom) * h / 2};
    });
    const room = Math.max(80, viewport.clientWidth - 24 - (boxes.length - 1) * 8);
    const fitWidth = room / boxes.reduce((sum, b) => sum + b.width, 0);
    const fitHeight = Math.max(80, viewport.clientHeight - 24) / Math.max(...boxes.map(b => b.height));
    const scale = options.fit === 'page' ? Math.min(fitWidth, fitHeight)
        : options.fit === 'height' ? fitHeight : fitWidth * (options.fit === 'zoom' ? options.zoom : 1);
    sheets.forEach(({frame, surface}, i) => {
        const {x, y, width, height} = boxes[i];
        frame.style.width = width * scale + 'px';
        frame.style.height = height * scale + 'px';
        surface.style.transform = 'translate(' + width * scale / 2 + 'px,' + height * scale / 2 +
            'px) rotate(' + options.rotation + 'deg) scale(' + scale + ') translate(' + -x + 'px,' + -y + 'px)';
    });
    return scale / fitWidth;
}

export function selectionAnchor() {
    const selection = window.getSelection();
    if (!selection?.rangeCount || selection.isCollapsed) return null;
    const range = selection.getRangeAt(0);
    const element = range.startContainer.parentElement?.closest('.scan-text');
    if (!element || !element.contains(range.endContainer)) return null;
    const prefix = document.createRange();
    prefix.selectNodeContents(element);
    prefix.setEnd(range.startContainer, range.startOffset);
    const excerpt = range.toString().slice(0, 2000);
    if (!excerpt.trim()) return null;
    return {page: Number(element.dataset.page), textOffset: prefix.toString().length,
        length: excerpt.length, excerpt, color: 'yellow'};
}

function textRange(root, start, length) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let at = 0, range;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const end = at + node.length;
        if (!range && start >= at && start < end) {
            range = document.createRange();
            range.setStart(node, start - at);
        }
        if (range && start + length <= end) {
            range.setEnd(node, start + length - at);
            return range;
        }
        at = end;
    }
}

export function paintMarks(sheets, bookmarks, query) {
    if (!window.CSS?.highlights || !window.Highlight) return;
    const marks = new Highlight(), matches = new Highlight();
    for (const {number, layer} of sheets) {
        for (const mark of bookmarks) {
            if (mark.sectionId !== 'scan:' + number || !mark.length) continue;
            const range = textRange(layer, mark.textOffset, mark.length);
            if (range && range.toString().replace(/\s+/g,' ').trim() === mark.excerpt?.replace(/\s+/g,' ').trim()) marks.add(range);
        }
        if (query) {
            const text = layer.textContent.toLowerCase(), needle = query.toLowerCase();
            for (let i = text.indexOf(needle); i >= 0 && matches.size < 100; i = text.indexOf(needle, i + needle.length)) {
                const range = textRange(layer, i, needle.length);
                if (range) matches.add(range);
            }
        }
    }
    CSS.highlights.set('scan-marks', marks);
    CSS.highlights.set('scan-matches', matches);
}
