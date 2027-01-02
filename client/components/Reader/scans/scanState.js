import {reactive, ref} from 'vue';
import {readerCompletion, queueNextVolume} from '../readerContinuation';

export function useScanState(props) {
    const key = 'inpx.scan.' + JSON.stringify([location.pathname, props.userId, props.uid]);
    const server = !!props.initialState?.progress && !!props.userId;
    let local = {};
    try { local = JSON.parse(localStorage.getItem(key) || '{}') || {}; } catch { /* optional */ }
    const progress = server ? props.initialState.progress : local.progress;
    let saved = {};
    if (progress?.sectionId?.startsWith('scan:')) {
        try { saved = JSON.parse(progress.sectionId.slice(5)) || {}; } catch { /* previous format */ }
    }
    const view = reactive({
        fit: ['page','width','height','zoom'].includes(saved.fit) ? saved.fit : 'page',
        zoom: Math.min(5, Math.max(.25, Number(saved.zoom) || 1)),
        rotation: [90,180,270].includes(saved.rotation) ? saved.rotation : 0,
        crop: saved.crop === true, paired: saved.paired === true, cover: saved.cover !== false,
        night: saved.night === true, contrast: Math.min(170, Math.max(70, Number(saved.contrast) || 100)),
    });
    const resume = Math.max(1, (Number(progress?.pageIndex) || 0) + 1);
    const bookmarks = ref((server ? props.initialState.bookmarks : local.bookmarks) || []);
    const notice = ref('');
    const conflict = ref(null);
    const generation = props.initialState?.progressGeneration || 0;
    let revision = progress?.revision || 0;
    let savedPercent = readerCompletion(0, progress).percent;
    let pending = null, timer, saving = false;

    function writeLocal() {
        try { localStorage.setItem(key, JSON.stringify(local)); }
        catch { notice.value = 'Не удалось сохранить позицию в браузере.'; }
    }

    async function flush() {
        clearTimeout(timer);
        if (!pending || saving || conflict.value) return;
        const patch = pending;
        pending = null;
        if (!server) {
            local.progress = patch;
            writeLocal();
            return;
        }
        saving = true;
        try {
            const result = await props.api.updateReaderProgress(props.uid,
                {...patch, generation, baseRevision: revision},
                {userId: props.userId, suppressProfileLogin: true});
            const current = result.progress;
            if (current?.conflict || current?.generationMismatch || current?.reset) {
                pending = null;
                conflict.value = current;
            } else if (current) {
                revision = current.revision;
                notice.value = '';
                const {percent, finished} = readerCompletion(savedPercent, current);
                savedPercent = percent;
                if (finished && props.book.series) {
                    const {book, uid, userId, config} = props;
                    const active = () => (!pending || pending.percent >= .999) &&
                        userId === props.config.currentUserId && props.config.profileAuthorized;
                    await queueNextVolume(props.api, {book, uid, userId, config, generation}, active)
                        .catch(() => { if (active()) notice.value = 'Не удалось проверить следующий том серии.'; });
                }
            }
        } catch {
            if (!pending) pending = patch;
            notice.value = 'Не удалось синхронизировать позицию. Проверьте соединение.';
        } finally {
            saving = false;
            if (pending && pending !== patch) flush();
        }
    }

    function save(number, pages) {
        if (!pages || !number || conflict.value) return;
        pending = {pageIndex: number - 1, percent: number / pages, hidden: false,
            textOffset: -1, textSnippet: 'Страница ' + number + ' из ' + pages,
            sectionId: 'scan:' + JSON.stringify(view), updatedAt: new Date().toISOString()};
        clearTimeout(timer);
        timer = setTimeout(flush, 500);
    }

    async function changeBookmark(item, remove = false) {
        if (server) {
            const result = remove ? await props.api.deleteReaderBookmark(props.uid, item.id)
                : item.id ? await props.api.updateReaderBookmark(props.uid, item.id, item)
                    : await props.api.addReaderBookmark(props.uid, item);
            bookmarks.value = result.bookmarks;
        } else {
            const list = bookmarks.value.filter(b => b.id !== item.id);
            if (!remove) list.unshift({...item, id: item.id || String(Date.now())});
            local.bookmarks = bookmarks.value = list;
            writeLocal();
        }
    }

    return {view, resume, bookmarks, server, notice, conflict, save, flush, changeBookmark};
}
