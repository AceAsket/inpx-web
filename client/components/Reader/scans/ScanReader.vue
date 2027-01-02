<template>
    <section ref="root" class="scan-reader" :class="{'scan-night':view.night, 'scan-focus':focus}" aria-label="Читалка документов">
        <header class="scan-header">
            <button type="button" aria-label="Назад" title="Назад" @click="emit('back')"><q-icon name="la la-arrow-left"/></button>
            <div class="scan-title"><strong>{{ book.title || 'Без названия' }}</strong>
                <span>{{ [format || book.ext.toUpperCase(),book.author].filter(Boolean).join(' · ') }}</span></div>
            <nav aria-label="Инструменты чтения">
                <button v-for="tool in tools" :key="tool.id" :aria-label="tool.name" :title="tool.name"
                    :aria-pressed="panel===tool.id" @click="toggle(tool.id)"><q-icon :name="'la la-'+tool.icon"/></button>
                <button class="scan-wide" aria-label="Полный экран" title="Полный экран" @click="fullscreen">
                    <q-icon :name="full ? 'la la-compress' : 'la la-expand'"/></button>
            </nav>
        </header>
        <div class="scan-body">
            <div ref="viewport" class="scan-viewport" tabindex="0" aria-label="Страницы книги"
                @wheel.ctrl.prevent="zoomBy($event.deltaY<0?1.15:1/1.15,$event)"
                @pointerdown="pointerStart" @pointermove="pointerMove" @pointerup="pointerEnd" @pointercancel="drag=null"
                @dblclick="doubleClick">
                <div ref="spreadEl" class="scan-spread" :style="{filter:pageFilter}" />
            </div>
            <button v-if="focus" class="scan-restore" title="Показать панели" aria-label="Показать панели" @click="focus=false"><q-icon name="la la-expand-arrows-alt"/></button>
            <div v-if="busy && !error" class="scan-busy" role="status"><q-icon name="la la-spinner" class="icon-rotate"/> {{ pages ? 'Загрузка страницы' : 'Открываем книгу' }}</div>
            <div v-if="error" class="scan-message" role="alert">
                <q-icon name="la la-exclamation-triangle"/><strong>Не удалось открыть {{ pages ? 'страницу' : 'книгу' }}</strong>
                <p>{{ error }}</p><button class="scan-primary" @click="retry">Повторить</button>
                <button @click="emit('back')">Вернуться</button>
            </div>
            <form v-if="passwordNeeded" class="scan-message" @submit.prevent="submitPassword(password)">
                <strong>{{ wrongPassword ? 'Неверный пароль' : 'PDF защищён паролем' }}</strong>
                <input ref="passwordInput" v-model="password" type="password" placeholder="Пароль документа" aria-label="Пароль документа" autocomplete="off"/>
                <button class="scan-primary">Открыть</button><button type="button" @click="submitPassword(null)">Отмена</button>
            </form>
            <div v-if="!error && (conflict || notice || message)" class="scan-notice" role="status">
                <template v-if="conflict">Позиция изменена на другом устройстве.
                    <button @click="reload">Загрузить сохранённую</button>
                </template>
                <template v-else>{{ message || notice }}</template>
            </div>
            <button v-if="selection && !panel" class="scan-quote scan-primary" @mousedown.prevent @click="compose(selection)">
                <q-icon :name="laHighlighterSolid"/> Выделить и добавить заметку
            </button>
            <button v-if="panel" class="scan-scrim" aria-label="Закрыть панель" @click="panel=''" />
            <aside v-if="panel" class="scan-panel" :aria-label="panelTitle">
                <div class="scan-panel-head"><strong>{{ panelTitle }}</strong>
                    <button aria-label="Закрыть" @click="panel=''"><q-icon name="la la-times"/></button></div>
                <template v-if="panel==='contents'">
                    <p v-if="!outline.length" class="scan-subtle">В книге нет доступного оглавления. Введите номер страницы внизу.</p>
                    <button v-for="(row,i) in outline" :key="i" class="scan-link" :class="{active:row===chapter}"
                        :style="{paddingLeft:8+Math.min(6,row.depth)*14+'px'}" @click="jump(row.page)">
                        <span>{{ row.title || 'Страница '+row.page }}</span><small>{{ row.page }}</small>
                    </button>
                </template>
                <template v-if="panel==='search'">
                    <form class="scan-find" @submit.prevent="search(false)">
                        <input ref="searchInput" v-model="query" type="search" maxlength="160" placeholder="Слово или фраза" aria-label="Поиск по тексту"/>
                        <button class="scan-primary" aria-label="Найти"><q-icon name="la la-search"/></button>
                    </form>
                    <p class="scan-subtle" role="status">{{ searchStatus || 'Поиск работает в документах с текстовым слоем.' }}</p>
                    <button v-for="hit of results" :key="hit.page" class="scan-link" @click="jump(hit.page)">
                        <span>{{ hit.snippet }}</span><small>{{ hit.page }}</small>
                    </button>
                    <button v-if="more" class="scan-primary" @click="search(true)">Искать дальше</button>
                </template>
                <template v-if="panel==='marks'">
                    <form v-if="draft" class="scan-compose" @submit.prevent="commitMark">
                        <strong>{{ draft.title }}</strong>
                        <blockquote v-if="draft.excerpt">{{ draft.excerpt }}</blockquote>
                        <textarea ref="noteInput" v-model="draft.note" maxlength="2000" rows="4" placeholder="Заметка (необязательно)" aria-label="Заметка"/>
                        <div><button class="scan-primary" :disabled="savingMark">Сохранить</button>
                            <button type="button" @click="draft=null">Отмена</button></div>
                    </form>
                    <button v-else class="scan-primary" :disabled="!pages" @click="compose()"><q-icon name="la la-plus"/> Закладка на стр. {{ page }}</button>
                    <p v-if="!server" class="scan-subtle">Без активного профиля закладки хранятся в этом браузере.</p>
                    <QuoteExport v-if="!draft" :book="book" :bookmarks="bookmarks" />
                    <p v-if="!bookmarks.length && !draft" class="scan-subtle">Здесь появятся закладки и выделения.</p>
                    <div v-for="mark in bookmarks" :key="mark.id" class="scan-mark">
                        <button class="scan-link" @click="jump(markPage(mark))"><strong>{{ mark.title }}</strong>
                            <small>{{ markPage(mark) }}</small></button>
                        <blockquote v-if="mark.excerpt">{{ mark.excerpt }}</blockquote>
                        <p v-if="mark.note">{{ mark.note }}</p>
                        <button title="Редактировать" aria-label="Редактировать" @click="draft={...mark}"><q-icon name="la la-pen"/></button>
                        <button title="Удалить" aria-label="Удалить" @click="deleteMark(mark)"><q-icon name="la la-trash"/></button>
                    </div>
                </template>
                <template v-if="panel==='view'">
                    <div class="scan-options">
                        <strong>Масштаб</strong>
                        <div class="scan-group">
                            <button v-for="opt in fits" :key="opt.id" :aria-pressed="view.fit===opt.id" @click="view.fit=opt.id">{{ opt.name }}</button>
                        </div>
                        <div class="scan-group">
                            <button aria-label="Уменьшить" @click="zoomBy(1/1.25)"><q-icon name="la la-minus"/></button>
                            <button title="По ширине" @click="view.fit='width'">{{ percent }}%</button>
                            <button aria-label="Увеличить" @click="zoomBy(1.25)"><q-icon name="la la-plus"/></button>
                        </div>
                        <strong>Страницы</strong>
                        <label><input v-model="view.paired" type="checkbox"/> Разворот</label>
                        <label v-if="view.paired"><input v-model="view.cover" type="checkbox"/> Обложка отдельно</label>
                        <label><input v-model="view.crop" type="checkbox"/> Обрезать пустые поля</label>
                        <button @click="rotate"><q-icon :name="laRedoAltSolid"/> Повернуть на 90°</button>
                        <strong>Изображение</strong>
                        <label><input v-model="view.night" type="checkbox"/> Ночной режим</label>
                        <label>Контраст <span>{{ view.contrast }}%</span></label>
                        <input v-model.number="view.contrast" aria-label="Контраст" type="range" min="70" max="170" step="5"/>
                        <button @click="view.contrast=100;view.rotation=0;view.crop=false;view.night=false;view.fit='page'">Сбросить вид</button>
                        <button @click="fullscreen"><q-icon name="la la-expand"/> Полный экран</button>
                        <button @click="panel='';focus=true"><q-icon name="la la-eye-slash"/> Скрыть панели</button>
                        <small class="scan-subtle">← → листать · + − масштаб · Ctrl+F поиск · Esc закрыть</small>
                    </div>
                </template>
            </aside>
        </div>
        <footer class="scan-footer">
            <button aria-label="Предыдущая страница" :disabled="!canPrev" @click="step(-1)"><q-icon name="la la-angle-left"/></button>
            <form class="scan-counter" @submit.prevent="jump(pageInput)">
                <input v-model="pageInput" type="text" inputmode="numeric" aria-label="Страница" @focus="$event.target.select()" @change="jump(pageInput)"/>
                <span>/ {{ pages || '…' }}</span>
            </form>
            <input class="scan-track" type="range" min="1" :max="pages || 1" :value="page" :disabled="!pages"
                aria-label="Переход по книге" @input="pageInput=$event.target.value" @change="jump($event.target.value)"/>
            <button aria-label="Следующая страница" :disabled="!canNext" @click="step(1)"><q-icon name="la la-angle-right"/></button>
            <div class="scan-wide scan-actions">
                <button title="Разворот" aria-label="Разворот" :aria-pressed="view.paired" @click="view.paired=!view.paired"><q-icon name="la la-book-open"/></button>
                <button title="Вся страница" aria-label="Вся страница" :aria-pressed="view.fit==='page'" @click="view.fit='page'"><q-icon name="la la-expand-arrows-alt"/></button>
                <button title="По ширине" aria-label="По ширине" :aria-pressed="view.fit==='width'" @click="view.fit='width'"><q-icon :name="laArrowsAltHSolid"/></button>
                <button title="Уменьшить" aria-label="Уменьшить масштаб" @click="zoomBy(.8)"><q-icon name="la la-minus"/></button>
                <button class="scan-pct" title="Масштаб относительно ширины" @click="toggle('view')">{{ percent }}%</button>
                <button title="Увеличить" aria-label="Увеличить масштаб" @click="zoomBy(1.25)"><q-icon name="la la-plus"/></button>
            </div>
        </footer>
    </section>
</template>

<script setup>
import {computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch} from 'vue';
import {useRoute} from 'vue-router';
import {shortcut} from '../readerKeys';
import QuoteExport from '../QuoteExport.vue';
import {laArrowsAltHSolid, laHighlighterSolid, laRedoAltSolid} from '@quasar/extras/line-awesome';
import {openScan} from './scanDocument';
import {useScanState} from './scanState';
import {contentBox, layout, paintMarks, selectionAnchor, spread} from './scanLayout';

const props = defineProps({
    book: {type: Object, required: true},
    uid: {type: String, required: true},
    api: {type: Object, required: true},
    config: {type: Object, required: true},
    initialState: Object,
    userId: String,
});
const emit = defineEmits(['back']);
const route = useRoute();
const {view, resume, bookmarks, server, notice, conflict, save, flush, changeBookmark} = useScanState(props);
const tools = [
    {id:'contents',name:'Оглавление',icon:'list'}, {id:'search',name:'Поиск',icon:'search'},
    {id:'marks',name:'Закладки',icon:'bookmark'}, {id:'view',name:'Вид',icon:'sliders-h'},
];
const fits = [{id:'page',name:'Целиком'},{id:'width',name:'Ширина'},{id:'height',name:'Высота'}];
const panel = ref(''), panelTitle = computed(() => tools.find(t => t.id===panel.value)?.name);
const root = ref(null), viewport = ref(null), spreadEl = ref(null);
const page = ref(1), pages = ref(0), pageInput = ref('1'), format = ref('');
const outline = shallowRef([]), busy = ref(true), error = ref(''), message = ref('');
const passwordNeeded = ref(false), password = ref(''), wrongPassword = ref(false), passwordInput = ref(null);
const full = ref(false), focus = ref(false), percent = ref(100);
const query = ref(''), searchInput = ref(null), searchStatus = ref(''), results = ref([]), needle = ref('');
const selection = ref(null), draft = ref(null), noteInput = ref(null), savingMark = ref(false);
const numbers = computed(() => spread(page.value, pages.value, view.paired, view.cover));
const canPrev = computed(() => numbers.value[0] > 1);
const canNext = computed(() => numbers.value.at(-1) < pages.value);
const chapter = computed(() => outline.value.filter(row => row.page <= page.value).at(-1));
const pageFilter = computed(() => (view.night ? 'invert(1) hue-rotate(180deg) ' : '') + 'contrast(' + view.contrast + '%)');
let lifetime, render, reader, resize, drag, passwordResolve, loadedPage = 0;
let sheets = [], renderEdge = 0, searchId = 0, resizeTimer, prefetchTimer, messageTimer;

function flash(text) {
    message.value = text;
    clearTimeout(messageTimer);
    messageTimer = setTimeout(() => { message.value = ''; }, 4000);
}
function toggle(id) {
    panel.value = panel.value===id ? '' : id;
    if (panel.value==='search') nextTick(() => searchInput.value?.focus());
}
watch(panel, value => {
    searchId++;
    if (value !== 'marks') draft.value = null;
    nextTick(reflow);
});
function requestPassword(wrong) {
    password.value = '';
    wrongPassword.value = wrong;
    passwordNeeded.value = true;
    nextTick(() => passwordInput.value?.focus());
    return new Promise(resolve => { passwordResolve = resolve; });
}
function submitPassword(value) {
    passwordResolve?.(value);
    passwordResolve = null;
    password.value = '';
    passwordNeeded.value = false;
}
async function start() {
    lifetime?.abort();
    lifetime = props.api.readerDocumentController();
    const {signal} = lifetime;
    error.value = '';
    busy.value = true;
    try {
        signal.throwIfAborted();
        const source = await openScan(props.api, props.uid, props.userId, signal, requestPassword);
        if (signal.aborted) return;
        if (!Number.isInteger(source.pages) || source.pages < 1) throw new Error('В книге нет страниц.');
        reader = source;
        format.value = source.format;
        pages.value = source.pages;
        source.outline.then(rows => { if (!signal.aborted) outline.value = rows; });
        jump(Number(route.query.page) || resume);
    } catch (e) {
        if (!signal.aborted) { error.value = e.message; busy.value = false; }
    }
}
function reload() { location.reload(); }
function retry() { if (reader) draw(); else start(); }
function step(direction) {
    if (direction > 0 && canNext.value) jump(numbers.value.at(-1)+1);
    else if (direction < 0 && canPrev.value) jump(numbers.value[0]-1);
}
function jump(value) {
    if (!pages.value) return;
    const target = Math.round(Number(value));
    const before = page.value;
    page.value = Number.isFinite(target) && target ? Math.max(1, Math.min(pages.value, target)) : page.value;
    pageInput.value = String(page.value);
    panel.value = '';
    if (before === page.value && loadedPage === before && !error.value) return;
    draw();
}
watch(() => route.query.page, value => { if (value) jump(value); });
function resolution() {
    const el = viewport.value;
    const ratio = Math.min(2, window.devicePixelRatio || 1);
    const target = (view.fit === 'page' ? Math.max(el.clientHeight, el.clientWidth / numbers.value.length)
        : view.fit === 'height' ? el.clientHeight * 1.5
            : el.clientWidth / numbers.value.length * 1.5 * (view.fit === 'zoom' ? view.zoom : 1)) * ratio;
    const sizes = reader.format === 'PDF' && numbers.value.length === 1 ? [1024,1600,2048,2560,3200,4096] : [1024,1600,2048,2560];
    return sizes.find(size => size >= target) || sizes.at(-1);
}
async function draw(preserve = false) {
    if (!reader || lifetime.signal.aborted) return;
    clearTimeout(prefetchTimer);
    render?.abort();
    render = new AbortController();
    const {signal} = render;
    const edge = resolution();
    const visible = numbers.value;
    error.value = '';
    busy.value = true;
    selection.value = null;
    try {
        const ready = await Promise.all(visible.map(async number => {
            const frame = document.createElement('article');
            frame.className = 'scan-sheet';
            frame.setAttribute('aria-label', 'Страница ' + number);
            const surface = document.createElement('div'), canvas = document.createElement('canvas');
            const layer = document.createElement('div');
            surface.className = 'scan-surface';
            layer.className = 'scan-text';
            layer.dataset.page = String(number);
            surface.append(canvas,layer);
            frame.append(surface);
            const overlay = await reader.draw(number, edge, canvas, layer, signal, jump);
            signal.throwIfAborted();
            surface.style.width = canvas.width + 'px';
            surface.style.height = canvas.height + 'px';
            return {frame, surface, canvas, layer, number, overlay, crop: contentBox(canvas)};
        }));
        if (signal.aborted) return;
        const el = viewport.value;
        const y = el.scrollTop / Math.max(1, el.scrollHeight);
        sheets = ready;
        renderEdge = edge;
        spreadEl.value.replaceChildren(...sheets.map(s => s.frame));
        reflow();
        el.scrollTop = preserve ? y * el.scrollHeight : 0;
        if (!preserve) el.scrollLeft = 0;
        paintMarks(sheets, bookmarks.value, needle.value);
        for (const {overlay} of ready) {
            // Text and links are optional, damaged overlays must never hide the page.
            if (overlay) overlay().then(() => {
                if (!signal.aborted) paintMarks(sheets, bookmarks.value, needle.value);
            }).catch(() => {});
        }
        loadedPage = page.value;
        save(loadedPage, pages.value);
        const next = visible.at(-1) + 1;
        if (next <= pages.value && !navigator.connection?.saveData) {
            prefetchTimer = setTimeout(() => {
                if (!signal.aborted) reader.prefetch(next, edge).catch(() => {});
            }, 550);
        }
    } catch (e) {
        if (!signal.aborted) {
            error.value = e.message || 'Ошибка отрисовки страницы.';
            spreadEl.value.replaceChildren();
            sheets = [];
        }
    } finally {
        if (!signal.aborted) busy.value = false;
    }
}
function reflow() {
    if (!sheets.length || !viewport.value) return;
    percent.value = Math.round(layout(sheets, viewport.value, view) * 100);
    const el = viewport.value;
    el.style.touchAction = el.scrollWidth > el.clientWidth + 2 ? 'pan-x pan-y pinch-zoom' : 'pan-y pinch-zoom';
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
        if (!busy.value && resolution() > renderEdge) draw(true);
    }, 240);
}
function zoomBy(multiplier, event) {
    const el = viewport.value, rect = el.getBoundingClientRect();
    const x = event ? event.clientX - rect.left : el.clientWidth / 2;
    const y = event ? event.clientY - rect.top : el.clientHeight / 2;
    const u = (el.scrollLeft + x) / el.scrollWidth, v = (el.scrollTop + y) / el.scrollHeight;
    view.zoom = Math.max(.25, Math.min(5, percent.value / 100 * multiplier));
    view.fit = 'zoom';
    nextTick(() => el.scrollTo(el.scrollWidth*u-x, el.scrollHeight*v-y));
}
function rotate() { view.rotation = (view.rotation + 90) % 360; }
watch(() => [view.paired, view.cover], () => draw());
watch(view, () => {
    reflow();
    if (loadedPage && !busy.value) save(loadedPage, pages.value);
});
async function fullscreen() {
    panel.value = '';
    try {
        if (document.fullscreenElement) await document.exitFullscreen();
        else await document.documentElement.requestFullscreen();
    } catch { focus.value = !focus.value; }
}
function onFullscreen() { full.value = !!document.fullscreenElement; }
function doubleClick(event) {
    if (event.target.closest('.scan-text span')) return;
    if (view.fit === 'page') view.fit = 'width';
    else view.fit = 'page';
}

function pointerStart(event) {
    if (!event.isPrimary || event.button !== 0 || event.target.closest('.scan-text span,button')) {
        drag = null;
        return;
    }
    const el = viewport.value;
    drag = {x:event.clientX, y:event.clientY, left:el.scrollLeft, top:el.scrollTop, touch:event.pointerType==='touch'};
    if (!drag.touch) el.setPointerCapture(event.pointerId);
}
function pointerMove(event) {
    if (!drag || drag.touch) return;
    viewport.value.scrollTo(drag.left + drag.x - event.clientX, drag.top + drag.y - event.clientY);
}
function pointerEnd(event) {
    if (!drag) return;
    const gesture = drag;
    drag = null;
    if (!gesture.touch) return;
    const dx = event.clientX - gesture.x, dy = event.clientY - gesture.y;
    if (Math.abs(dx) > 48 && Math.abs(dx) > 1.5 * Math.abs(dy) &&
        viewport.value.scrollWidth <= viewport.value.clientWidth + 2) step(dx < 0 ? 1 : -1);
}
function key(event) {
    if (event.defaultPrevented || event.altKey || passwordNeeded.value) return;
    if (event.key === 'Escape') {
        if (panel.value) panel.value = '';
        else if (focus.value) focus.value = false;
        else if (!document.fullscreenElement) emit('back');
        return;
    }
    if ((event.ctrlKey || event.metaKey) && event.code === 'KeyF') {
        event.preventDefault();
        panel.value = 'search';
        nextTick(() => searchInput.value?.focus());
        return;
    }
    if (event.ctrlKey || event.metaKey || event.target.closest('input,textarea,select') || panel.value) return;
    switch (event.key) {
        case 'ArrowLeft': case 'PageUp': step(-1); break;
        case 'ArrowRight': case 'PageDown': step(1); break;
        case 'Home': jump(1); break;
        case 'End': jump(pages.value); break;
        case '+': case '=': zoomBy(1.25); break;
        case '-': zoomBy(.8); break;
        default:
            switch (shortcut(props.userId,event)) {
                case 'back': step(-1); break;
                case 'next': step(1); break;
                case 'contents': toggle('contents'); break;
                case 'search': toggle('search'); break;
                case 'bookmarks': toggle('marks'); break;
                case 'fullscreen': fullscreen(); break;
                case '': if (event.code === 'KeyR') rotate(); else return; break;
                default: return;
            }
    }
    event.preventDefault();
}

let nextSearchPage = 1;
const more = ref(false);
async function search(append = false) {
    if (!reader || !query.value.trim()) return;
    if (!append || query.value.trim() !== needle.value) {
        results.value = [];
        needle.value = query.value.trim();
        nextSearchPage = 1;
    }
    const token = ++searchId;
    more.value = false;
    paintMarks(sheets, bookmarks.value, needle.value);
    const target = needle.value.toLowerCase();
    // Bound a single search on large books, particularly when each DjVu
    // text layer requires a server round trip.
    const end = Math.min(pages.value, nextSearchPage + (reader.format==='PDF' ? 249 : 29));
    let failures = 0;
    for (let n = nextSearchPage; n <= end; n++) {
        searchStatus.value = 'Поиск · ' + n + ' / ' + pages.value;
        let text;
        try { text = await reader.text(n); }
        catch { failures++; text = ''; }
        if (token !== searchId) return;
        const clean = text.replace(/\s+/g,' ');
        const index = clean.toLowerCase().indexOf(target);
        if (index >= 0) results.value.push({page:n, snippet: clean.slice(Math.max(0,index-33),index+target.length+54)});
        nextSearchPage = n + 1;
        if (n % 15 === 0) await new Promise(resolve => setTimeout(resolve, 0));
        if (token !== searchId) return;
    }
    searchStatus.value = (results.value.length ? 'Найдено страниц: ' + results.value.length : 'Совпадений нет. В сканах может отсутствовать текст.') +
        (failures ? ' Не удалось проверить страниц: ' + failures : '');
    more.value = end < pages.value;
}
watch(query, () => {
    searchId++;
    results.value = [];
    searchStatus.value = '';
    needle.value = '';
    more.value = false;
    paintMarks(sheets, bookmarks.value, '');
});
function onSelection() { selection.value = selectionAnchor(); }
function markPage(mark) {
    return Number(mark.sectionId?.match(/^scan:(\d+)$/)?.[1]) || Math.max(1,Math.round(mark.percent*pages.value));
}
function compose(anchor = null) {
    if (!loadedPage || busy.value) return;
    const number = anchor?.page || page.value;
    draft.value = {title:'Страница ' + number, percent:number/pages.value, sectionId:'scan:'+number,
        excerpt:anchor?.excerpt || '', note:'', ...(anchor ? {color:'yellow',textOffset:anchor.textOffset,length:anchor.length} : {})};
    panel.value = 'marks';
    nextTick(() => noteInput.value?.focus());
}
async function commitMark() {
    if (!draft.value || savingMark.value) return;
    savingMark.value = true;
    try {
        await changeBookmark({...draft.value});
        draft.value = null;
        window.getSelection()?.removeAllRanges();
        flash('Закладка сохранена');
    } catch { flash('Не удалось сохранить закладку.'); }
    finally { savingMark.value = false; }
}
async function deleteMark(mark) {
    if (!window.confirm('Удалить закладку «' + mark.title + '»?')) return;
    try {
        await changeBookmark(mark, true);
        if (draft.value?.id === mark.id) draft.value = null;
    } catch { flash('Не удалось удалить закладку.'); }
}
watch(bookmarks, () => paintMarks(sheets, bookmarks.value, needle.value));
function onVisibility() { if (document.hidden) flush(); }
onMounted(() => {
    resize = new ResizeObserver(reflow);
    resize.observe(viewport.value);
    window.addEventListener('keydown', key);
    document.addEventListener('selectionchange', onSelection);
    document.addEventListener('fullscreenchange', onFullscreen);
    document.addEventListener('visibilitychange', onVisibility);
    window.addEventListener('pagehide', flush);
    window.addEventListener('online', flush);
    start();
});
onBeforeUnmount(() => {
    searchId++;
    flush();
    lifetime?.abort();
    render?.abort();
    submitPassword(null);
    resize?.disconnect();
    clearTimeout(resizeTimer);
    clearTimeout(prefetchTimer);
    clearTimeout(messageTimer);
    window.removeEventListener('keydown', key);
    document.removeEventListener('selectionchange', onSelection);
    document.removeEventListener('fullscreenchange', onFullscreen);
    document.removeEventListener('visibilitychange', onVisibility);
    window.removeEventListener('pagehide', flush);
    window.removeEventListener('online', flush);
    window.CSS?.highlights?.delete('scan-marks');
    window.CSS?.highlights?.delete('scan-matches');
});
</script>

<style src="./scanReader.css"></style>
