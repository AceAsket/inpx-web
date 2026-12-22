const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

async function testLazyImagesLimitRequestsAndReleaseDetachedPages() {
    const source = fs.readFileSync(path.join(__dirname, '../client/components/Reader/readerLazyImages.js'), 'utf8');
    const revoked = [];
    let observe;
    class Observer {
        constructor(callback) { observe = callback; }
        observe() {}
        unobserve() {}
        disconnect() {}
    }
    const Images = new Function('IntersectionObserver', 'URL', source.replace('export default class', 'return class'))(Observer, {
        createObjectURL: blob => 'blob:' + blob,
        revokeObjectURL: url => revoked.push(url),
    });
    const pending = [];
    const images = new Images((slot, signal) => new Promise(resolve => pending.push({slot, signal, resolve})));
    const nodes = [0, 0, 1, 2, 3].map(readerLazy => ({
        dataset: {readerLazy: String(readerLazy)},
        removeAttribute(name) { delete this[name]; },
    }));
    const root = {contains: img => nodes.includes(img), querySelectorAll: () => nodes};
    images.sync(root);
    assert.deepEqual(pending, []);
    observe(nodes.slice(0, 4).map(target => ({target, isIntersecting: true})));
    assert.deepEqual(pending.map(job => job.slot), [0, 1]);
    pending[0].resolve('first');
    await Promise.resolve();
    assert.equal(nodes[0].src, 'blob:first');
    assert.equal(nodes[1].src, 'blob:first');
    assert.deepEqual(pending.map(job => job.slot), [0, 1, 2]);
    observe([{target: nodes[0], isIntersecting: false}]);
    assert.deepEqual(revoked, []);
    const detached = nodes.splice(1, 2);
    images.sync(root);
    assert.deepEqual(revoked, ['blob:first']);
    assert(pending[1].signal.aborted);
    pending[1].resolve('late');
    await Promise.resolve();
    assert.equal(detached[1].src, undefined);
    images.disconnect();
    assert(pending[2].signal.aborted);
    assert.equal(images.visible.size, 0);
    assert.equal(images.observed.size, 0);
}

async function testLazyImageRecentCacheAndAnnotationDialog() {
    const source = fs.readFileSync(path.join(__dirname, '../client/components/Reader/readerLazyImages.js'), 'utf8');
    let observe;
    class Observer {
        constructor(callback) { observe = callback; }
        observe() {}
        unobserve() {}
        disconnect() {}
    }
    const Images = new Function('IntersectionObserver', 'URL', source.replace('export default class', 'return class'))(Observer, {
        createObjectURL: blob => 'blob:' + blob.slot,
        revokeObjectURL() {},
    });
    const calls = [];
    const images = new Images(async slot => {
        calls.push(slot);
        const mib = slot === 6 ? 5 : slot === 5 ? 3 : 1;
        return {slot, size: mib * 1024 * 1024};
    });
    const nodes = Array.from({length: 7}, (_, i) => ({
        dataset: {readerLazy: String(i)},
        removeAttribute(name) { delete this[name]; },
    }));
    const root = {contains: img => nodes.slice(0, 6).includes(img), querySelectorAll: () => nodes.slice(0, 6)};
    const annotation = {contains: img => nodes[6] === img, querySelectorAll: () => [nodes[6]]};
    images.sync(root, annotation);
    async function show(i) {
        observe([{target: nodes[i], isIntersecting: true}]);
        await Promise.resolve();
        assert.equal(nodes[i].src, 'blob:' + i);
    }
    for (const i of [0, 1, 2, 3, 0, 4, 5]) {
        await show(i);
        observe([{target: nodes[i], isIntersecting: false}]);
        assert(!nodes[i].src);
        assert(images.recent.size <= 4 && images.recentBytes <= 4 * 1024 * 1024);
    }
    assert.deepEqual(calls, [0, 1, 2, 3, 4, 5]);
    assert.deepEqual([...images.recent.keys()], [4, 5]);
    await show(6);
    images.sync(root);
    assert(!nodes[6].src);
    assert(!images.recent.has(6));
    images.sync(root, null, annotation);
    await show(6);
    images.sync(root, null, null);
    assert(!nodes[6].src);
    images.disconnect();
    assert.equal(images.recent.size, 0);
    assert.equal(images.recentBytes, 0);
}

module.exports = [testLazyImagesLimitRequestsAndReleaseDetachedPages, testLazyImageRecentCacheAndAnnotationDialog];
