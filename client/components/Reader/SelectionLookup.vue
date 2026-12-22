<template>
    <q-dialog :model-value="true" @update:model-value="$emit('close')">
        <q-card class="selection-lookup column no-wrap">
            <q-card-section class="row items-center">
                <strong class="text-h6">{{ lookup.mode === 'mentions' ? 'Упоминания ранее' : 'Словарь и перевод' }}</strong>
                <q-space /><q-btn flat round aria-label="Закрыть" icon="la la-times" @click="$emit('close')" />
            </q-card-section>
            <q-card-section class="scroll">
                <template v-if="lookup.mode === 'mentions'">
                    <p>«{{ lookup.text }}» · до 40 совпадений в загруженном тексте до выделения</p>
                    <p v-if="!lookup.items.length && !lookup.error">
                        Ранее не встречалось.
                    </p>
                    <button v-for="hit in lookup.items" :key="hit.offset" class="earlier-hit" @click="$emit('jump', hit.offset)">
                        …{{ hit.left }}<mark>{{ hit.match }}</mark>{{ hit.right }}…
                    </button>
                </template>
                <template v-else>
                    <form class="row items-center q-gutter-sm" @submit.prevent="find">
                        <q-input v-model="query" class="col" dense outlined maxlength="128" label="Слово" />
                        <q-btn type="submit" color="primary" label="Найти" no-caps :disable="busy || !dictionary" />
                    </form>
                    <p v-if="dictionary" class="q-mt-sm">
                        {{ dictionary.name }} · {{ dictionary.count }} слов
                    </p>
                    <p v-if="answer" class="lookup-answer">
                        {{ answer }}
                    </p>
                    <p>Для перевода подключите двуязычный StarDict. Словарь хранится в этом браузере, запросы остаются на устройстве.</p>
                    <label class="lookup-files">
                        Выберите вместе .ifo, .idx и .dict или .dict.dz
                        <input type="file" multiple :disabled="busy" @change="install" />
                    </label>
                    <q-btn v-if="dictionary" flat no-caps label="Удалить словарь" :disable="busy" @click="remove" />
                    <p v-if="busy" role="status">
                        Обработка…
                    </p>
                </template>
                <p v-if="lookup.error || error" role="alert">
                    {{ lookup.error || error }}
                </p>
            </q-card-section>
        </q-card>
    </q-dialog>
</template>
<script setup>
import {onMounted, ref, shallowRef} from 'vue';
import localForage from 'localforage';
import {importStarDict, lookupWord} from './selectionLookup';
const props = defineProps({lookup:{type:Object, required:true}});
defineEmits(['jump','close']);
const query = ref(props.lookup.text.slice(0,128));
const dictionary = shallowRef(null), busy = ref(false), error = ref(''), answer = ref('');
const storage = localForage.createInstance({name:'inpxStarDict', driver:localForage.INDEXEDDB});
async function run(action) {
    error.value = answer.value = '';
    busy.value = true;
    try {
        if (action) await action();
        if (dictionary.value) answer.value = await lookupWord(dictionary.value, query.value) || 'Слово не найдено. Попробуйте начальную форму.';
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
function find() { return run(); }
function install(event) {
    const files = Array.from(event.target.files);
    event.target.value = '';
    if (files.length) return run(async() => {
        const next = await importStarDict(files);
        await storage.setItem('current', next);
        dictionary.value = next;
    });
}
function remove() {
    return run(async() => {
        await storage.removeItem('current');
        dictionary.value = null;
    });
}
onMounted(() => {
    if (props.lookup.mode === 'dictionary')
        run(async() => {dictionary.value = await storage.getItem('current');});
});
</script>
<style scoped>
.selection-lookup { width:540px; max-width:94vw; max-height:80dvh; overflow-wrap:anywhere; }
.earlier-hit { display:block; width:100%; padding:12px 0; text-align:left; font:inherit; border:0; border-top:1px solid #8886; color:inherit; background:none; cursor:pointer; }
.earlier-hit:hover { background:#8882; }
.lookup-answer { white-space:pre-line; font-size:1.1rem; }
.lookup-files input { display:block; max-width:100%; margin:.75rem 0; }
</style>
