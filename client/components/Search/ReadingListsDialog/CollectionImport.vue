<template>
    <q-dialog :model-value="true" :persistent="saving" @update:model-value="close">
        <q-card class="collection-import column no-wrap">
            <q-card-section class="row items-center">
                <h2 class="text-h6 q-ma-none">
                    Подборки и история чтения
                </h2>
                <q-space /><q-btn flat round icon="la la-times" aria-label="Закрыть" :disable="saving" @click="close" />
            </q-card-section>
            <q-card-section class="scroll">
                <template v-if="!rows.length">
                    <p>Выберите подборку. Поиск идёт только по доступным вам книгам.</p>
                    <q-btn
                        v-for="group in collections" :key="group.name" class="full-width q-mb-sm" outline no-caps
                        :label="group.name + ' · ' + group.books.length" @click="preset(group)"
                    />
                    <p class="q-mt-md">
                        Или откройте CSV из Goodreads или LiveLib либо свой список JSON. До 5000 книг, 4 МиБ.
                    </p>
                    <input type="file" accept=".csv,.tsv,.json" aria-label="Выбрать файл" @change="fromFile" />
                </template>
                <template v-else>
                    <q-input v-model.trim="name" outlined dense maxlength="90" label="Название полки" :disable="saving" />
                    <p class="q-mt-sm">
                        Поиск {{ done }} из {{ rows.length }} · выбрано {{ selected }} · нет в библиотеке {{ missing }}
                    </p>
                    <q-linear-progress v-if="running" :value="done / rows.length" />
                    <p v-if="!running">
                        Существующие одноимённые полки будут дополнены. Прогресс чтения останется прежним. Статусы сохранятся на отдельных полках.
                    </p>
                    <p v-if="!running && root.$store.state.config.clientApi?.features?.includes('libraryActivity')">
                        Живая подборка сохранит и ненайденные книги. До 1000 позиций во всех живых подборках профиля. Следить за ними можно в разделе «Профиль → Живые подборки».
                    </p>
                    <q-checkbox v-if="rows.some(row => row.rating)" v-model="ratings" label="Создать полки по моим оценкам" />
                    <div v-if="rows.length > 30" class="row items-center justify-between q-my-sm">
                        <q-btn flat dense no-caps label="Назад" :disable="!start" @click="start -= 30" />
                        <span>{{ start + 1 }}–{{ Math.min(start + 30, rows.length) }}</span>
                        <q-btn flat dense no-caps label="Далее" :disable="start + 30 >= rows.length" @click="start += 30" />
                    </div>
                    <div v-for="(row, index) in rows.slice(start, start + 30)" :key="index + start" class="collection-item">
                        <strong>{{ row.title }}</strong> · {{ row.author }}
                        <span v-if="row.read"> · Прочитано</span><span v-else-if="row.want"> · Хочу прочитать</span><span v-else-if="row.reading"> · Читаю</span>
                        <select v-if="row.choices?.length" v-model="row.uid" :aria-label="row.title" :disabled="saving">
                            <option value="">
                                Не добавлять · выберите издание
                            </option>
                            <option v-for="book in row.choices" :key="book._uid" :value="book._uid">
                                {{ [book.author, book.title, book.ext, book.lang, book.sourceId, book.libid].filter(Boolean).join(' · ') }}
                            </option>
                        </select>
                        <div v-else>
                            {{ row.choices ? 'Нет в библиотеке' : 'Ожидает поиска' }}
                        </div>
                    </div>
                </template>
            </q-card-section>
            <q-card-actions v-if="rows.length || error" align="right">
                <span v-if="error" class="full-width text-negative" role="alert">{{ error }}</span>
                <q-btn flat no-caps :label="running ? 'Остановить' : 'К выбору'" :disable="saving" @click="reset" />
                <q-btn v-if="rows.length && root.$store.state.config.clientApi?.features?.includes('libraryActivity')"
                    no-caps outline color="primary" :disable="running || !name || done !== rows.length || saving || rows.length > 1000"
                    label="Сохранить живую подборку" @click="saveLive" />
                <q-btn
                    v-if="rows.length" no-caps color="primary" :disable="running || !selected || !name || done !== rows.length"
                    :loading="saving" label="Добавить на полки" @click="save"
                />
            </q-card-actions>
        </q-card>
    </q-dialog>
</template>
<script setup>
import {computed, getCurrentInstance, onBeforeUnmount, ref} from 'vue';
import {collections, parseReadingList, matchReadingRow, readingShelves} from './readingImport';
const emit = defineEmits(['close','saved']);
const root = getCurrentInstance().proxy.$root;
const owner = root.$store.state.config.currentUserId;
const name = ref(''), rows = ref([]), start = ref(0), done = ref(0), error = ref('');
const running = ref(false), saving = ref(false), ratings = ref(false);
const selected = computed(() => rows.value.filter(row => row.uid).length);
const missing = computed(() => rows.value.filter(row => row.choices?.length === 0).length);
let controller;
function reset() {
    controller?.abort();
    rows.value = [];
    done.value = start.value = 0;
    error.value = '';
    ratings.value = running.value = false;
}
function close() { reset(); emit('close'); }
onBeforeUnmount(() => controller?.abort());
function checkProfile() {
    if (owner !== root.$store.state.config.currentUserId) throw new Error('Профиль изменился. Откройте подборки заново.');
}
async function fromFile(event) {
    const file = event.target.files[0];
    event.target.value = '';
    if (!file) return;
    try {
        if (file.size > 4 * 1024 * 1024) throw new Error('Размер файла превышает 4 МиБ');
        const bytes = await file.arrayBuffer();
        let text;
        try {text = new TextDecoder('utf-8', {fatal:true}).decode(bytes);}
        catch {text = new TextDecoder('windows-1251').decode(bytes);}
        await match(file.name.replace(/\.[^.]+$/, '').slice(0,90), parseReadingList(text, /\.json$/i.test(file.name)));
    } catch (e) { error.value = e.message; }
}
function preset(group) {
    return match(group.name, group.books.map(([title, author]) => ({title,author})));
}
async function match(label, list) {
    reset();
    controller = new AbortController();
    const signal = controller.signal;
    name.value = label;
    rows.value = list;
    running.value = true;
    try {
        for (const row of rows.value) {
            checkProfile();
            const result = await matchReadingRow(row, (q,s) => root.api.bookSearch(q,s), signal);
            if (signal.aborted) return;
            Object.assign(row, result);
            done.value++;
        }
    } catch (e) { if (!signal.aborted) error.value = e.message; }
    finally { if (!signal.aborted) running.value = false; }
}
async function saveLive() {
    saving.value = true;
    try {
        checkProfile();
        await root.api.activity('saveCollection', {name:name.value, rows:rows.value.map(({author,title,isbn,uid,choices}) =>
            ({author,title,isbn,uid,choices:!!choices?.length && !uid}))});
        root.notify.success('Подборка и список ожидания сохранены в профиле');
        close();
    } catch (e) { error.value = e.message; }
    finally { saving.value = false; }
}
async function save() {
    saving.value = true;
    try {
        checkProfile();
        const lists = readingShelves(rows.value, name.value, ratings.value);
        const result = await root.api.importReadingLists({lists, user:{}});
        emit('saved', result);
        close();
    } catch (e) { error.value = e.message; }
    finally { saving.value = false; }
}
</script>
<style scoped>
.collection-import { width:620px; max-width:96vw; max-height:90dvh; }
.collection-item { padding:.65rem 0; border-top:1px solid #8885; overflow-wrap:anywhere; }
.collection-item select { display:block; width:100%; padding:.45rem; margin-top:.3rem; background:inherit; color:inherit; border:1px solid #8889; border-radius:5px; }
.collection-item option { color:CanvasText; background:Canvas; }
</style>
