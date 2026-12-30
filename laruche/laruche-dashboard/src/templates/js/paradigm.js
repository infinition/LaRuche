/* Procedural memory controls. The node authenticates all access to the local service. */
LaRuche.Paradigm = (function(){
  'use strict';
  function t(key, vars){ return LaRuche.i18n.t('paradigm.' + key, vars); }
  function element(tag, text, cls){
    var node = document.createElement(tag);
    if(text !== undefined) node.textContent = text;
    if(cls) node.className = cls;
    return node;
  }
  function number(value){ return new Intl.NumberFormat(LaRuche.i18n.get()).format(value || 0); }
  async function request(path, body){
    var controller = new AbortController();
    var timeout = setTimeout(function(){ controller.abort(); }, 12000);
    try {
      var options = {credentials:'include', cache:'no-store', signal:controller.signal};
      if(body !== undefined){ options.method='POST'; options.headers={'Content-Type':'application/json'}; options.body=JSON.stringify(body); }
      var response = await fetch(LaRuche.API.base + '/api/paradigm/' + path, options);
      var data = await response.json();
      if(!response.ok) throw new Error(data.error || 'service_unavailable');
      return data;
    } finally { clearTimeout(timeout); }
  }
  function errorMessage(error){
    var known = ['admin_required', 'service_unavailable', 'service_incompatible', 'local_service_required', 'persistence_required'];
    return t(known.indexOf(error.message) >= 0 ? error.message : 'request_failed');
  }
  function mount(host){
    host.replaceChildren();
    var root = element('section', undefined, 'paradigm-panel');
    host.appendChild(root);
    var config = null, telemetry = null, busy = false, refreshing = false, exporting = false;
    var offset = 0, kind = 'trusted', total = 0, pageSize = 20, generation = 0;
    var heading = element('div', undefined, 'paradigm-heading');
    var titles = element('div');
    titles.append(element('h2', t('title')), element('p', t('intro'), 'paradigm-muted'));
    var refresh = element('button', t('refresh'), 'btn btn-secondary');
    heading.append(titles, refresh); root.appendChild(heading);
    var reqCard = element('div', undefined, 'settings-card');
    reqCard.append(element('h3', t('requirementsTitle')), element('p', t('requirementsBody'), 'paradigm-muted'));
    root.appendChild(reqCard);
    var notice = element('p', t('loading'), 'paradigm-notice'); notice.setAttribute('role','status'); root.appendChild(notice);
    var controls = element('div', undefined, 'settings-card paradigm-controls');
    var enabledLabel = element('label', undefined, 'paradigm-toggle');
    var enabled = element('input'); enabled.type='checkbox'; enabled.setAttribute('role','switch');
    enabledLabel.append(enabled, element('span', t('enabled')));
    var observeLabel = element('label', undefined, 'paradigm-toggle');
    var observe = element('input'); observe.type='checkbox';
    observeLabel.append(observe, element('span', t('observeOnly')));
    var captureLabel = element('label', undefined, 'paradigm-toggle');
    var capture = element('input'); capture.type='checkbox';
    captureLabel.append(capture, element('span', t('capture')));
    var modeHint = element('p', '', 'paradigm-muted');
    controls.append(enabledLabel, observeLabel, captureLabel, modeHint, element('p', t('captureHint'), 'paradigm-muted'));
    root.appendChild(controls);
    var metrics = element('div', undefined, 'paradigm-metrics'); root.appendChild(metrics);
    var statNodes = {};
    ['reflexes','deliberations','examples','families'].forEach(function(key){
      var card = element('div', undefined, 'settings-card paradigm-stat');
      var value = element('strong', number(0)); statNodes[key]=value;
      card.append(value, element('span', t(key))); metrics.appendChild(card);
    });
    var familyBox = element('div', undefined, 'settings-card');
    familyBox.appendChild(element('h3', t('familyTitle')));
    var families = element('div', undefined, 'paradigm-families'); familyBox.appendChild(families); root.appendChild(familyBox);
    var decisionBox = element('div', undefined, 'settings-card');
    decisionBox.append(element('h3', t('decisionTitle')), element('p', t('decisionHint'), 'paradigm-muted'));
    var decisions = element('div', undefined, 'paradigm-records'); decisionBox.appendChild(decisions); root.appendChild(decisionBox);
    var evidence = element('div', undefined, 'settings-card');
    evidence.append(element('h3', t('experienceTitle')), element('p', t('experienceHint'), 'paradigm-muted'));
    var actions = element('div', undefined, 'paradigm-actions');
    var selector = element('select'); selector.setAttribute('aria-label',t('dataset'));
    ['trusted','raw'].forEach(function(value){ var option=element('option',t(value)); option.value=value; selector.appendChild(option); });
    var download = element('button', t('exportDataset'), 'btn btn-secondary');
    var report = element('button', t('exportReport'), 'btn btn-secondary');
    actions.append(selector, download, report); evidence.appendChild(actions);
    var progress = element('p','', 'paradigm-muted'); progress.setAttribute('role','status'); evidence.appendChild(progress);
    var records = element('div', undefined, 'paradigm-records'); evidence.appendChild(records);
    var pages = element('div', undefined, 'paradigm-actions');
    var previous = element('button',t('previous'),'btn btn-secondary');
    var page = element('span','', 'paradigm-muted');
    var next = element('button',t('next'),'btn btn-secondary');
    pages.append(previous,page,next); evidence.appendChild(pages); root.appendChild(evidence);

    function sync(){
      enabled.disabled=busy || !config;
      enabled.checked=!!config && config.mode !== 'off';
      observe.checked=!!config && config.mode === 'observe';
      observe.disabled=busy || !enabled.checked;
      capture.checked=!!config && config.capture_enabled;
      capture.disabled=busy || !config || !config.capture_available;
      modeHint.textContent=config ? t('mode_' + config.mode) : '';
      download.disabled=!config || exporting || (kind === 'raw' && !config.raw_available);
      report.disabled=!telemetry || exporting;
      selector.disabled=exporting;
      previous.disabled=offset === 0;
      next.disabled=offset + pageSize >= total;
    }
    async function update(body){
      busy=true; sync();
      try { config=await request('config',body); notice.textContent=t('saved'); }
      catch(error){ notice.textContent=errorMessage(error); }
      finally { busy=false; sync(); }
      await refreshData();
    }
    enabled.onchange=function(){ update({mode:enabled.checked ? 'active' : 'off'}); };
    observe.onchange=function(){ update({mode:observe.checked ? 'observe' : 'active'}); };
    capture.onchange=function(){ update({capture_enabled:capture.checked}); };
    function detail(row, title, className){
      var box=element('details',undefined,'paradigm-record ' + (className || ''));
      box.append(element('summary',title),element('pre',JSON.stringify(row,null,2)));
      return box;
    }
    async function refreshData(){
      if(refreshing || busy || !root.isConnected) return;
      refreshing=true; refresh.disabled=true;
      try {
        var values=await Promise.all([request('config'),request('telemetry'),request('log?last=30')]);
        if(!root.isConnected) return;
        config=values[0]; telemetry=values[1];
        statNodes.reflexes.textContent=number(telemetry.reflex_decisions);
        statNodes.deliberations.textContent=number(telemetry.deliberative_decisions);
        statNodes.examples.textContent=number(telemetry.buffer.trusted_traces);
        statNodes.families.textContent=number(telemetry.active_families.length);
        families.replaceChildren();
        Object.entries(telemetry.trust_manifest).forEach(function(entry){
          var chip=element('div',undefined,'paradigm-family');
          chip.append(element('code',entry[0]),element('span',t('trust_' + entry[1]),'paradigm-badge ' + (entry[1] === 'active' ? 'is-reflex' : '')));
          families.appendChild(chip);
        });
        if(!families.childElementCount) families.appendChild(element('p',t('noFamilies'),'paradigm-muted'));
        // Keep an expanded audit row stable while the user reads it.
        if(!decisions.querySelector('details[open]')){
          decisions.replaceChildren();
          values[2].decisions.slice().reverse().forEach(function(row){
            var reason=row.reason ? t('reason_' + row.reason) : t('executed');
            if(reason.indexOf('paradigm.') === 0) reason=t('otherReason');
            var title=t(row.source === 'reflex' ? 'reflexDecision' : 'modelDecision') + ' · ' +
              (row.action || row.proposed_action || t('pending')) + ' · ' + reason;
            decisions.appendChild(detail(row,title,row.source === 'reflex' ? 'is-reflex' : ''));
          });
          if(!decisions.childElementCount) decisions.appendChild(element('p',t('noDecisions'),'paradigm-muted'));
        }
        notice.textContent=t('updated',{time:new Intl.DateTimeFormat(LaRuche.i18n.get(),{timeStyle:'medium'}).format(new Date())});
      } catch(error){ config=null; notice.textContent=errorMessage(error); }
      finally { refreshing=false; refresh.disabled=false; sync(); }
    }
    async function loadPage(){
      var token=++generation;
      records.replaceChildren(element('p',t('loading'),'paradigm-muted'));
      try {
        var data=await request('experiences?kind=' + kind + '&offset=' + offset + '&limit=' + pageSize);
        if(token !== generation || !root.isConnected) return;
        total=data.total; records.replaceChildren();
        data.records.forEach(function(row,index){
          records.appendChild(detail(row,number(offset+index+1) + ' · ' +
            (row.action || row.executed_action || row.episode_status || t('episode')) + ' · ' + (row.family || row.episode_id)));
        });
        if(!data.records.length) records.appendChild(element('p',t(kind === 'raw' ? 'noRaw' : 'noExamples'),'paradigm-muted'));
        page.textContent=t('page',{first:number(total ? offset+1 : 0),last:number(offset+data.records.length),total:number(total)});
      } catch(error){ records.replaceChildren(element('p',errorMessage(error),'paradigm-muted')); }
      sync();
    }
    function saveFile(content, filename, mime){
      var url=URL.createObjectURL(new Blob([content],{type:mime}));
      var link=element('a'); link.href=url; link.download=filename; document.body.appendChild(link); link.click(); link.remove();
      setTimeout(function(){ URL.revokeObjectURL(url); },60000);
    }
    download.onclick=async function(){
      exporting=true; sync(); progress.textContent=t('exporting');
      try {
        var start=0, count=null, chunks=[];
        while(count === null || start < count){
          var data=await request('experiences?kind=' + kind + '&offset=' + start + '&limit=500');
          if(count === null){
            count=data.total;
            chunks.push(JSON.stringify({record:'export_manifest',schema:data.schema,kind:kind,total:count,encoder:data.encoder,exported_at:new Date().toISOString()}));
          }
          var selected=data.records.slice(0,count-start);
          if(!selected.length && start < count) throw new Error('incomplete_export');
          selected.forEach(function(row){ chunks.push(JSON.stringify(row)); });
          start+=selected.length;
        }
        saveFile(chunks.join('\n')+'\n','paradigm-'+kind+'-'+new Date().toISOString().slice(0,10)+'.jsonl','application/x-ndjson');
        progress.textContent=t('exported',{count:number(count)});
      } catch(error){ progress.textContent=errorMessage(error); }
      finally { exporting=false; sync(); }
    };
    report.onclick=async function(){
      exporting=true; sync();
      try {
        var values=await Promise.all([request('config'),request('telemetry'),request('log?last=500')]);
        saveFile(JSON.stringify({schema:'paradigm-report-1',exported_at:new Date().toISOString(),config:values[0],telemetry:values[1],decisions:values[2].decisions},null,2),
          'paradigm-report-'+new Date().toISOString().slice(0,10)+'.json','application/json');
        progress.textContent=t('reportExported');
      } catch(error){ progress.textContent=errorMessage(error); }
      finally { exporting=false; sync(); }
    };
    selector.onchange=function(){ kind=selector.value; offset=0; sync(); loadPage(); };
    previous.onclick=function(){ offset=Math.max(0,offset-pageSize); loadPage(); };
    next.onclick=function(){ offset+=pageSize; loadPage(); };
    refresh.onclick=function(){ refreshData(); loadPage(); };
    sync(); refreshData(); loadPage();
    var timer=setInterval(function(){
      if(!root.isConnected){ clearInterval(timer); return; }
      if(document.visibilityState === 'visible' && root.getClientRects().length) refreshData();
    },5000);
  }
  return {mount:mount};
})();
