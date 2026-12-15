// Bound compressed blobs separately from the images currently on screen.
const MAX_RECENT = 4;
const MAX_BYTES = 4 * 1024 * 1024;

// Observe only hydrated images. The pagination sandbox never gets a source URL.
export default class ReaderLazyImages {
    constructor(fetchImage) {
        this.fetchImage = fetchImage;
        this.observed = new Set();
        this.visible = new Map();
        this.recent = new Map();
        this.recentBytes = 0;
        this.active = 0;
        this.observer = new IntersectionObserver(entries => {
            for (const {target, isIntersecting} of entries) {
                if (!this.observed.has(target)) continue;
                if (isIntersecting) this.show(target);
                else this.hide(target);
            }
            this.pump();
        }, {rootMargin: '240px 0px'});
    }

    sync(root, annotation) {
        for (const img of this.observed) {
            if (root.contains(img) || annotation?.contains(img)) continue;
            this.observer.unobserve(img);
            this.observed.delete(img);
            this.hide(img);
        }
        for (const container of [root, annotation]) {
            if (!container) continue;
            for (const img of container.querySelectorAll('img[data-reader-lazy]')) {
                if (this.observed.has(img)) continue;
                this.observed.add(img);
                this.observer.observe(img);
            }
        }
    }

    show(img) {
        const slot = Number(img.dataset.readerLazy);
        let item = this.visible.get(slot);
        if (!item) {
            item = {nodes: new Set()};
            const cached = this.recent.get(slot);
            if (cached) {
                this.recent.delete(slot);
                this.recentBytes -= cached.size;
                item.blob = cached;
                item.url = URL.createObjectURL(cached);
            }
            this.visible.set(slot, item);
        }
        item.nodes.add(img);
        img.alt = '';
        if (item.url) img.src = item.url;
    }

    hide(img) {
        const slot = Number(img.dataset.readerLazy);
        const item = this.visible.get(slot);
        if (!item?.nodes.delete(img)) return;
        img.removeAttribute('src');
        if (item.nodes.size) return;
        this.visible.delete(slot);
        item.controller?.abort();
        if (item.url) URL.revokeObjectURL(item.url);
        if (item.blob?.size > 0 && item.blob.size <= MAX_BYTES) {
            this.recent.set(slot, item.blob);
            this.recentBytes += item.blob.size;
            while (this.recent.size > MAX_RECENT || this.recentBytes > MAX_BYTES) {
                const oldest = this.recent.keys().next().value;
                this.recentBytes -= this.recent.get(oldest).size;
                this.recent.delete(oldest);
            }
        }
    }

    pump() {
        for (const [slot, item] of this.visible) {
            if (this.active >= 2) break;
            if (item.controller || item.url) continue;
            item.controller = new AbortController();
            this.active++;
            this.load(slot, item);
        }
    }

    async load(slot, item) {
        const {signal} = item.controller;
        try {
            const blob = await this.fetchImage(slot, signal);
            if (signal.aborted) return;
            item.blob = blob;
            item.url = URL.createObjectURL(blob);
            for (const img of item.nodes) img.src = item.url;
        } catch {
            // A missing image must not block reading. Re-entering the page retries it.
            if (!signal.aborted) {
                for (const img of item.nodes) img.alt = 'Иллюстрация недоступна';
            }
        } finally {
            this.active--;
            this.pump();
        }
    }

    disconnect() {
        this.observer.disconnect();
        for (const img of this.observed) this.hide(img);
        this.observed.clear();
        this.recent.clear();
        this.recentBytes = 0;
    }
}
