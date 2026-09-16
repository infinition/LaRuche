// Run with Playwright installed; CHROME_PATH selects an existing browser.
const fs=require('fs'),path=require('path');
const {chromium}=require('playwright');
(async()=>{
const browser=await chromium.launch({executablePath:process.env.CHROME_PATH || (process.platform==='darwin'?'/Applications/Google Chrome.app/Contents/MacOS/Google Chrome':undefined),headless:true});
try {
 const page=await browser.newPage();
 await page.route('http://reasoning.test/',route=>route.fulfill({contentType:'text/html',body:'<button id="showReasoningToggle"></button><div id="chatContainer"></div>'}));
 await page.goto('http://reasoning.test/');
 const src=fs.readFileSync(path.join(__dirname,'../src/templates/js/chat.js'),'utf8');
 await page.addStyleTag({content:fs.readFileSync(path.join(__dirname,'../src/templates/app.css'),'utf8')});
 const toggle=src.slice(src.indexOf('  function toggleReasoning(enabled)'),src.indexOf('  function toggleNoThink(enabled)'));
 const f=src.slice(src.indexOf('  var _lastThinkRow=null;'),src.indexOf('  function closeAssistantSegmentForTool()'));
 await page.addScriptTag({content:`var _liveThinkEl=null,_lastReasoningText='',currentAssistantRow=null,currentAssistantMsg=null;
 var LaRuche={i18n:{t:()=> 'Raisonnement'}};
 function clearResponseTimeout(){} function removeTypingIndicator(){} function scrollToBottom(){}
 function addMessage(){let row=document.createElement('div');row.className='message-row assistant';row.innerHTML='<div class="message-wrapper"><div class="message"></div></div>';document.getElementById('chatContainer').appendChild(row);return {row,msgEl:row.querySelector('.message')};}
 ${f}
 ${toggle}`});
 const result=await page.evaluate(()=>{
   showReasoning({text:'Premier',live:true});showReasoning({text:'Premier puis second',live:true});
   if(document.querySelectorAll('[data-reasoning]').length!==1)throw Error('duplicate live row');
   showReasoning({text:'Premier puis second',live:false});
   showReasoning({text:'Premier puis second',live:false});
   if(document.querySelectorAll('[data-reasoning]').length!==1)throw Error('duplicate final row');
   if(document.querySelector('.message').textContent!=='Premier puis second')throw Error('lost text');
   if(document.querySelector('.cc-collapsed'))throw Error('collapsed reasoning');
   showReasoning({text:'<img src=x onerror=alert(1)>',live:true});
   if(document.querySelector('img'))throw Error('unsafe rendering');
   for(const initial of ['', 'Réponse déjà en cours']) {
     document.getElementById('chatContainer').replaceChildren();
     _liveThinkEl=null;_lastReasoningText='';
     const answer=addMessage();
     currentAssistantRow=answer.row;currentAssistantMsg=answer.msgEl;
     answer.msgEl.textContent=initial;
     showReasoning({text:'Réflexion',live:true});
     showReasoning({text:'Réflexion complète',live:false});
     answer.msgEl.textContent='Réponse finale';
     const rows=[...document.querySelectorAll('.message-row')];
     if(rows.length!==2 || rows[0].dataset.reasoning!=='true' || rows[1]!==answer.row)
       throw Error('answer must follow reasoning, including late reasoning');
   }
   // A second reasoning after the answer opens its own block; the final copy of
   // the first one (longer by the deltas the throttle skipped) completes the
   // first block instead of opening a third.
   document.getElementById('chatContainer').replaceChildren();
   _liveThinkEl=null;_lastReasoningText='';_lastThinkRow=null;currentAssistantRow=null;currentAssistantMsg=null;
   showReasoning({text:'Premier bloc en cours',live:true});
   closeLiveReasoning();
   const answer1=addMessage(); answer1.msgEl.textContent='Réponse 1';
   showReasoning({text:'Premier bloc en cours, fin',live:false});
   showReasoning({text:'Second bloc',live:true});
   showReasoning({text:'Second bloc complet',live:false});
   const blocs=[...document.querySelectorAll('[data-reasoning] .message')].map(e=>e.textContent);
   if(blocs.length!==2) throw Error('expected two reasoning blocks, got '+blocs.length);
   if(blocs[0]!=='Premier bloc en cours, fin' || blocs[1]!=='Second bloc complet') throw Error('blocks mixed up: '+JSON.stringify(blocs));
   const ordre=[...document.querySelectorAll('.message-row')];
   if(ordre[0].dataset.reasoning!=='true' || ordre[1]!==answer1.row || ordre[2].dataset.reasoning!=='true') throw Error('second reasoning must follow the first answer');
   toggleReasoning(false);
   if(getComputedStyle(document.querySelector('[data-reasoning]')).display!=='none')throw Error('toggle did not hide reasoning');
   if(localStorage.getItem('laruche_show_reasoning')!=='0')throw Error('preference not saved');
   toggleReasoning(true);
   const reasoning=document.querySelector('[data-reasoning] .message');
   document.documentElement.style.setProperty('--text-reasoning','#123456');
   if(getComputedStyle(reasoning).color!=='rgb(18, 52, 86)')throw Error('custom theme color ignored');
   document.documentElement.style.setProperty('--taille-msg','20px');
   document.documentElement.style.setProperty('--reasoning-size','0.9');
   if(getComputedStyle(reasoning).fontSize!=='18px')throw Error('reasoning size slider ignored');
   return 'Reasoning: visibility toggle, persisted preference, theme color/size, streaming, deduplication, safe rendering and order before empty/populated answers passed.';
 });
 console.log(result);
} finally {await browser.close();}
})().catch(e=>{console.error(e);process.exitCode=1});
