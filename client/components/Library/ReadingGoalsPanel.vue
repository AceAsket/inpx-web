<template>
    <section class="profile-section">
        <button type="button" class="goals-toggle" :aria-expanded="open" @click="open=!open">Мои цели <span aria-hidden="true">{{ open ? '▴' : '▾' }}</span></button>
        <div v-if="open" ref="panel" class="reading-goals"></div>
    </section>
</template>
<script setup>
import {ref,watch,onBeforeUnmount,inject} from 'vue';
import {libraryContextKey} from './libraryContext';
import mountGoals from './goals/panel';
import catalog from '../../../shared/reading-goals.json';
import './goals/panel.css';

const lib=inject(libraryContextKey);
const open=ref(false), panel=ref(null);
const profile=()=>lib.settings.value.currentUserId || lib.config.value.currentUserId;
const artwork=require.context('./goals/art',false,/\.jpg$/);
let release;
watch([panel,profile],([node,owner])=>{
    release?.();release=null;
    if(!node || !owner)return;
    function check(){if(profile()!==owner)throw new Error('Профиль изменился');}
    release=mountGoals(node,catalog,{
        image:id=>artwork('./'+id+'.jpg'),
        request:async params=>{check();const data=await lib.api.request({action:'reading-goals',...params},30,{suppressProfileLogin:true,userId:owner});check();return data;},
        search:async title=>{
            check();
            const data=await lib.api.search('title',{title,limit:20,offset:0,del:'0'});
            check();
            return (data.found || []).flatMap(group=>group.books || []).map(book=>({...book,uid:book._uid}));
        },
        share:async text=>{if(navigator.share)await navigator.share({text});else if(navigator.clipboard){await navigator.clipboard.writeText(text);window.alert('Скопировано');}else window.prompt('Скопируйте текст',text);}
    });
},{flush:'post'});
onBeforeUnmount(()=>release?.());
</script>
<style scoped>.goals-toggle{background:none;border:0;color:inherit;font:inherit;font-weight:600;width:100%;text-align:left;cursor:pointer}.goals-toggle span{float:right}</style>
