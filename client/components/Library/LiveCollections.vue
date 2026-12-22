<template>
    <p>Импортируйте список через «Управление полками → Подборки и история чтения» или добавьте книгу вручную. После переиндексации сервер проверит список ожидания.</p>
    <form class="row q-gutter-sm items-center" @submit.prevent="add">
        <q-input v-model="title" class="col" style="min-width:145px" dense outlined maxlength="512" label="Название книги" />
        <q-input v-model="author" class="col" style="min-width:145px" dense outlined maxlength="512" label="Автор" />
        <q-btn type="submit" color="primary" no-caps label="Ждать книгу" :disable="!title.trim() || !author.trim() || busy" />
    </form>
    <div v-if="lists.length" class="row justify-between items-center q-my-sm">
        <q-checkbox v-model="waiting" label="Только ожидаемые" />
        <q-btn flat no-caps icon="la la-sync" label="Проверить сейчас" :disable="busy" @click="run('refresh')" />
    </div>
    <q-linear-progress v-if="busy" indeterminate />
    <p v-if="error" class="text-negative" role="alert">{{ error }}</p>
    <p v-else-if="notice" role="status">{{ notice }}</p>
    <p v-if="!busy && !lists.length">Список ожидания пуст.</p>
    <details v-for="list in lists" :key="list.id" class="live-group" :open="list.id === lists[0].id">
        <summary>{{ list.name }} · найдено {{ list.rows.filter(r => r.uid).length }} из {{ list.rows.length }}</summary>
        <template v-for="(row,i) in list.rows" :key="i">
            <div v-if="!waiting || !row.uid" class="live-book">
                <b>{{ row.title }}</b> · {{ row.author }}<span v-if="row.isbn"> · ISBN {{ row.isbn }}</span>
                <div class="row items-center">
                    <q-btn v-if="row.uid" flat dense no-caps color="primary" :label="'Открыть · ' + (row.ext || '').toUpperCase()" @click="$emit('open',row)" />
                    <span v-else class="q-mr-sm">{{ row.choices ? 'Уточните издание' : 'В ожидании' }}</span>
                    <q-btn flat dense no-caps :label="row.uid ? 'Другое издание' : 'Выбрать вручную'" :disable="busy" @click="choose(list, row, i)" />
                    <q-btn v-if="list.id === 'waiting'" dense flat round icon="la la-times" :aria-label="'Убрать из ожидания ' + row.title"
                        :disable="busy" @click="run('removeWaiting',{id:list.id,index:i,title:row.title,author:row.author})" />
                </div>
                <div v-if="choice?.id === list.id && choice.index === i">
                    <form class="row q-gutter-sm" @submit.prevent="lookup">
                        <q-input v-model="query" class="col" dense outlined label="Поиск по названию" />
                        <q-btn type="submit" flat no-caps label="Найти" :disable="busy || !query.trim()" />
                        <q-btn flat round icon="la la-times" aria-label="Закрыть выбор" @click="choice = null" />
                    </form>
                    <div v-if="!options.length && !busy">Нет совпадений</div>
                    <q-btn v-for="item in options" :key="item._uid" flat no-caps color="primary" :disable="busy"
                        :label="[item.title, item.author, item.ext, item.lang, item.sourceId, item.libid].filter(Boolean).join(' · ')"
                        @click="run('selectEdition',{id:list.id,index:i,title:row.title,author:row.author,bookUid:item._uid})" />
                </div>
            </div>
        </template>
        <q-btn v-if="remove !== list.id" flat dense no-caps color="negative" label="Удалить подборку" @click="remove = list.id" />
        <div v-else>Удалить эту подборку вместе со списком ожидания?
            <q-btn flat no-caps label="Отмена" @click="remove = ''" />
            <q-btn flat no-caps color="negative" label="Удалить" :disable="busy" @click="run('removeCollection',{id:list.id})" />
        </div>
    </details>
</template>
<script setup>
import {getCurrentInstance,onMounted,ref} from 'vue';
defineEmits(['open']);
const root = getCurrentInstance().proxy.$root;
const lists = ref([]), waiting = ref(false), busy = ref(false), notice = ref(''), error = ref(''), remove = ref('');
const title = ref(''), author = ref(''), choice = ref(null), query = ref(''), options = ref([]);
const owner = root.$store.state.config.currentUserId;
function check() {
    if (owner !== root.$store.state.config.currentUserId) throw new Error('Профиль изменился');
}
function count() { return lists.value.flatMap(list => list.rows).filter(row => row.uid).length; }
async function run(operation, params) {
    busy.value = true;
    error.value = notice.value = '';
    choice.value = null;
    const before = count();
    try {
        check();
        if (operation) await root.api.activity(operation, params);
        check();
        lists.value = (await root.api.activity('collections')).items;
        if (operation === 'refresh') notice.value = 'Проверка завершена. Найдено книг — ' + count() + ', до проверки — ' + before + '.';
        if (operation === 'saveCollection') title.value = author.value = '';
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
async function add() {
    if (busy.value || !title.value.trim() || !author.value.trim()) return;
    await run('saveCollection',{waiting:true, rows:[{title:title.value, author:author.value}]});
    if (!error.value) await run('refresh');
}
function choose(list, row, index) {
    choice.value = {id:list.id,index};
    query.value = row.title;
    lookup();
}
async function lookup() {
    busy.value = true;
    error.value = '';
    options.value = [];
    try {
        check();
        options.value = (await root.api.bookSearch({title:query.value.trim(),limit:30,del:0})).found;
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
onMounted(() => run());
</script>
<style scoped>
.live-group { border-top:1px solid #8885; padding:.7rem 0; overflow-wrap:anywhere; }
.live-group summary { font-weight:600; cursor:pointer; }
.live-book { padding:.5rem 0; border-bottom:1px solid #8883; }
</style>
