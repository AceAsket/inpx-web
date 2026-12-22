<template>
    <div class="q-pa-sm">
        <div v-if="!uid" class="row items-center q-gutter-sm">
            <q-select v-model="channel" dense outlined emit-value map-options label="Канал" :options="options"
                style="min-width:145px" :disable="busy" @update:model-value="load(0)" />
            <q-checkbox :model-value="recommend" :disable="busy" label="Учитывать выдачи в рекомендациях"
                @update:model-value="enabled => change('recommend', {enabled})" />
        </div>
        <p v-if="error" class="text-negative" role="alert">{{ error }}</p>
        <q-linear-progress v-if="busy" indeterminate class="q-mt-sm" />
        <p v-else-if="!items.length && !error" class="q-mt-md">Записей пока нет.</p>
        <div v-for="(row,i) in items" :key="i" class="delivery">
            <button v-if="!uid" type="button" class="delivery-title text-primary" @click="$emit('open',row)">
                {{ row.title }} <small>{{ row.author }}</small>
            </button>
            <div>{{ channels[row.channel] }} · {{ row.format.toUpperCase() }} · {{ new Date(row.at).toLocaleString('ru') }}</div>
        </div>
        <div v-if="total > 50" class="row items-center justify-between q-my-sm">
            <q-btn flat no-caps label="Назад" :disable="busy || !offset" @click="load(offset - 50)" />
            <span>{{ offset + 1 }}–{{ offset + items.length }} из {{ total }}</span>
            <q-btn flat no-caps label="Далее" :disable="busy || offset + 50 >= total" @click="load(offset + 50)" />
        </div>
        <template v-if="!uid">
            <p class="q-my-md">Последние 5000 выдач доступных книг. Отправка означает, что сервис принял файл. Позиция чтения сохраняется отдельно.</p>
            <q-btn v-if="!confirm" flat no-caps color="negative" label="Очистить историю" :disable="busy" @click="confirm = true" />
            <div v-else>
                Удалить историю всех каналов этого профиля?
                <q-btn flat no-caps label="Отмена" @click="confirm = false" />
                <q-btn flat no-caps color="negative" :disable="busy" label="Удалить" @click="change('clear')" />
            </div>
        </template>
    </div>
</template>
<script setup>
import {getCurrentInstance, onMounted, ref} from 'vue';
import {channels} from './activityModel';
const props = defineProps({uid:{type:String, default:''}});
defineEmits(['open']);
const api = getCurrentInstance().proxy.$root.api;
const options = [{label:'Все каналы', value:''}, ...Object.entries(channels).map(([value,label]) => ({value,label}))];
const channel = ref(''), items = ref([]), busy = ref(false), error = ref(''), total = ref(0), offset = ref(0), confirm = ref(false), recommend = ref(true);
async function load(start) {
    busy.value = true;
    error.value = '';
    try {
        const data = await api.activity('history', {offset:start, channel:channel.value, bookUid:props.uid});
        items.value = data.items;
        total.value = data.total;
        offset.value = start;
        recommend.value = data.recommend;
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
async function change(operation, data) {
    busy.value = true;
    confirm.value = false;
    try {
        await api.activity(operation, data);
        await load(0);
    } catch (e) { error.value = e.message; }
    finally { busy.value = false; }
}
onMounted(() => load(0));
</script>
<style scoped>
.delivery { padding:.65rem 0; border-bottom:1px solid #8884; overflow-wrap:anywhere; }
.delivery-title { display:block; font:inherit; font-weight:600; background:none; border:none; cursor:pointer; padding:0; text-align:left; }
.delivery-title small { font-weight:400; }
</style>
