/* Vue compagnon de barre de menu: conversation flottante rapide, inspiree des
 * bulles Liquid Glass macOS, branchee sur la SPA et les sessions reelles de
 * LaRuche (chat, streaming, pieces jointes, dictee, historique et mode vocal).
 *
 * Etat par defaut: carte compacte (icone LaRuche + pilule + appel + saisie).
 * Depliage automatique au defilement (scroll / molette), au clic sur la pilule
 * ou a l'envoi d'un message. */
(function(){
  'use strict';

  var actif = location.search.indexOf('compagnon=1') !== -1;
  var deplie = false;
  var epingle = false;
  var histOuvert = false;
  var sessionsCache = [];
  var derniereSessionChargee = false;
  var derniereHauteur = 0;
  var dernierVerrou = null;
  var verrouDialogue = false;
  var chronoHauteur = null;

  function t(cle, repli){
    try {
      var v = window.LaRuche && LaRuche.i18n && LaRuche.i18n.t(cle);
      return (v && v !== cle) ? v : repli;
    } catch(e) {
      return repli;
    }
  }

  function esc(s){
    return (window.LaRuche && LaRuche.Utils && LaRuche.Utils.esc)
      ? LaRuche.Utils.esc(s) : String(s == null ? '' : s);
  }

  /* Envoie un ordre local a la coque Tauri sans exposer d'IPC au reseau. */
  function signalBureau(chemin){
    if (!window.__LARUCHE_BUREAU__) return;
    try {
      var a = document.createElement('a');
      a.href = 'laruche-bureau://' + chemin;
      a.style.display = 'none';
      document.body.appendChild(a);
      a.click();
      a.remove();
    } catch(e) {}
  }

  function definirHauteur(px){
    var cible = Math.round(Math.max(188, Math.min(680, px)));
    if (cible === derniereHauteur) return;
    derniereHauteur = cible;
    signalBureau('hauteur?px=' + cible);
  }

  function definirVerrou(etat){
    var v = !!etat;
    if (v === dernierVerrou) return;
    dernierVerrou = v;
    signalBureau('verrou?actif=' + (v ? '1' : '0'));
  }

  /* Icone officielle LaRuche aux sept alveoles dorees en degrade. */
  function svgLogoRuche(){
    return '<svg class="compagnon-logo-svg" viewBox="0 0 120 120" fill="none" aria-hidden="true">'
      + '<defs>'
      +   '<linearGradient id="lrHexTop" x1="0%" y1="0%" x2="100%" y2="100%">'
      +     '<stop offset="0%" stop-color="#ffe552"/>'
      +     '<stop offset="52%" stop-color="#f7ab1c"/>'
      +     '<stop offset="100%" stop-color="#d46e06"/>'
      +   '</linearGradient>'
      +   '<linearGradient id="lrHexCenter" x1="0%" y1="0%" x2="100%" y2="100%">'
      +     '<stop offset="0%" stop-color="#ffef78"/>'
      +     '<stop offset="100%" stop-color="#f5a623"/>'
      +   '</linearGradient>'
      +   '<linearGradient id="lrHexLow" x1="0%" y1="0%" x2="100%" y2="100%">'
      +     '<stop offset="0%" stop-color="#f59e0b"/>'
      +     '<stop offset="100%" stop-color="#b45309"/>'
      +   '</linearGradient>'
      + '</defs>'
      + '<g class="lr-hex-groupe">'
      +   '<polygon class="lr-hex h1" points="60,8 75,16.5 75,33.5 60,42 45,33.5 45,16.5" fill="url(#lrHexTop)"/>'
      +   '<polygon class="lr-hex h2" points="30.5,25 45.5,33.5 45.5,50.5 30.5,59 15.5,50.5 15.5,33.5" fill="url(#lrHexTop)"/>'
      +   '<polygon class="lr-hex h3" points="89.5,25 104.5,33.5 104.5,50.5 89.5,59 74.5,50.5 74.5,33.5" fill="url(#lrHexTop)"/>'
      +   '<polygon class="lr-hex h4" points="60,43 75,51.5 75,68.5 60,77 45,68.5 45,51.5" fill="url(#lrHexCenter)"/>'
      +   '<polygon class="lr-hex h5" points="30.5,61 45.5,69.5 45.5,86.5 30.5,95 15.5,86.5 15.5,69.5" fill="url(#lrHexLow)"/>'
      +   '<polygon class="lr-hex h6" points="89.5,61 104.5,69.5 104.5,86.5 89.5,95 74.5,86.5 74.5,69.5" fill="url(#lrHexLow)"/>'
      +   '<polygon class="lr-hex h7" points="60,78 75,86.5 75,103.5 60,112 45,103.5 45,86.5" fill="url(#lrHexLow)"/>'
      + '</g>'
      + '</svg>';
  }

  function nombreMessages(){
    var c = document.getElementById('chatContainer');
    if (!c) return 0;
    return c.querySelectorAll('.message-row').length;
  }

  function estVocalOuvert(){
    var ov = document.getElementById('voiceModeOverlay');
    return !!(ov && ov.classList.contains('open'));
  }

  function aPiecesJointes(){
    var p = document.getElementById('attachmentPreview');
    return !!(p && p.style.display !== 'none' && p.children.length > 0);
  }

  function sessionActiveId(){
    try {
      return (window.LaRuche && LaRuche.Chat && LaRuche.Chat.getSessionId && LaRuche.Chat.getSessionId()) || null;
    } catch(e) {
      return null;
    }
  }

  function formatDateCourte(raw){
    if (!raw) return '';
    try {
      var d = new Date(raw);
      if (isNaN(d.getTime())) return '';
      var now = new Date();
      var memeJour = d.toDateString() === now.toDateString();
      var lang = (window.LaRuche && LaRuche.i18n && LaRuche.i18n.get) ? LaRuche.i18n.get() : 'fr';
      if (memeJour) {
        return d.toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit' });
      }
      return d.toLocaleDateString(lang, { day: 'numeric', month: 'short' });
    } catch(e) {
      return '';
    }
  }

  /* Charge la derniere conversation existante quand l'utilisateur deplie la
   * bulle au scroll sans avoir encore envoye de nouveau message. */
  function chargerDerniereSessionSiVide(){
    if (derniereSessionChargee || nombreMessages() > 0) return;
    if (!window.LaRuche || !LaRuche.Chat || !LaRuche.Chat.switchSession) return;
    derniereSessionChargee = true;
    var base = (LaRuche.API && LaRuche.API.base) ? LaRuche.API.base : '';
    fetch(base + '/api/sessions', { credentials: 'include' })
      .then(function(r){ return r.ok ? r.json() : null; })
      .then(function(data){
        var liste = Array.isArray(data) ? data : (data && data.sessions) || [];
        sessionsCache = liste;
        if (liste.length > 0 && liste[0].id && nombreMessages() === 0) {
          LaRuche.Chat.switchSession(liste[0].id);
        }
      })
      .catch(function(){});
  }

  function deplier(chargerHistorique){
    if (!deplie) {
      deplie = true;
      if (chargerHistorique) chargerDerniereSessionSiVide();
      synchroniserEtat();
      setTimeout(function(){
        var c = document.getElementById('chatContainer');
        if (c) c.scrollTop = c.scrollHeight;
      }, 60);
    }
  }

  function replier(){
    fermerHistorique();
    if (deplie) {
      deplie = false;
      synchroniserEtat();
    }
  }

  /* ── Selecteur discret d'historique des conversations ── */
  function peindreListeHistorique(filtre){
    var listeEl = document.getElementById('compagnonHistListe');
    if (!listeEl) return;
    var q = String(filtre || '').trim().toLowerCase();
    var activeId = sessionActiveId();
    var filtrees = sessionsCache.filter(function(s){
      if (!q) return true;
      var titre = String(s.title || s.name || '').toLowerCase();
      return titre.indexOf(q) !== -1;
    });

    if (filtrees.length === 0) {
      listeEl.innerHTML = '<div class="compagnon-hist-vide">' + esc(t('compagnon.aucuneConv', 'No conversations yet')) + '</div>';
      return;
    }

    listeEl.innerHTML = filtrees.slice(0, 40).map(function(s){
      var titre = (s.title || s.name || '').trim() || t('compagnon.sansTitre', 'Untitled conversation');
      var dateStr = formatDateCourte(s.updated_at || s.created_at);
      var estActive = activeId && String(s.id) === String(activeId);
      return '<button type="button" class="compagnon-hist-item' + (estActive ? ' active' : '') + '" data-sid="' + esc(s.id) + '">'
        + '<span class="compagnon-hist-dot" aria-hidden="true"></span>'
        + '<span class="compagnon-hist-titre">' + esc(titre) + '</span>'
        + (dateStr ? '<span class="compagnon-hist-date">' + esc(dateStr) + '</span>' : '')
        + '</button>';
    }).join('');

    listeEl.querySelectorAll('.compagnon-hist-item').forEach(function(item){
      item.addEventListener('click', function(){
        var sid = item.getAttribute('data-sid');
        if (!sid) return;
        derniereSessionChargee = true;
        fermerHistorique();
        deplier(false);
        if (window.LaRuche && LaRuche.Chat && LaRuche.Chat.switchSession) {
          LaRuche.Chat.switchSession(sid);
        }
        setTimeout(function(){
          var c = document.getElementById('chatContainer');
          if (c) c.scrollTop = c.scrollHeight;
        }, 120);
      });
    });
  }

  function ouvrirHistorique(){
    var menu = document.getElementById('compagnonHistMenu');
    var btn = document.getElementById('compagnonHistorique');
    if (!menu) return;
    histOuvert = true;
    menu.classList.add('open');
    if (btn) btn.classList.add('active');
    synchroniserEtat();

    var recherche = document.getElementById('compagnonHistRecherche');
    if (recherche) {
      recherche.value = '';
      setTimeout(function(){ recherche.focus(); }, 30);
    }

    peindreListeHistorique('');
    var base = (LaRuche.API && LaRuche.API.base) ? LaRuche.API.base : '';
    fetch(base + '/api/sessions', { credentials: 'include' })
      .then(function(r){ return r.ok ? r.json() : null; })
      .then(function(data){
        sessionsCache = Array.isArray(data) ? data : (data && data.sessions) || [];
        peindreListeHistorique(recherche ? recherche.value : '');
      })
      .catch(function(){});
  }

  function fermerHistorique(){
    var menu = document.getElementById('compagnonHistMenu');
    var btn = document.getElementById('compagnonHistorique');
    if (!histOuvert) return;
    histOuvert = false;
    if (menu) menu.classList.remove('open');
    if (btn) btn.classList.remove('active');
    synchroniserEtat();
  }

  function synchroniserEtat(){
    if (!actif) return;
    var vocal = estVocalOuvert();
    document.body.classList.toggle('compagnon-ouvert', deplie);

    var stopBtn = document.getElementById('stopBtn');
    var enCours = !!(stopBtn && stopBtn.style.display !== 'none');
    var entete = document.getElementById('compagnonHeader');
    if (entete) entete.classList.toggle('en-cours', enCours);

    definirVerrou(vocal || verrouDialogue);

    if (vocal) {
      definirHauteur(450);
      return;
    }
    if (deplie) {
      definirHauteur(620);
      return;
    }
    if (histOuvert) {
      definirHauteur(420);
      return;
    }

    var saisie = document.getElementById('userInput');
    var extraSaisie = saisie ? Math.max(0, saisie.scrollHeight - 38) : 0;
    var extraPj = aPiecesJointes() ? 86 : 0;
    definirHauteur(204 + Math.min(extraSaisie, 56) + extraPj);
  }

  function planifierSync(){
    if (chronoHauteur) clearTimeout(chronoHauteur);
    chronoHauteur = setTimeout(synchroniserEtat, 24);
  }

  function majEtatEnvoi(){
    var saisie = document.getElementById('userInput');
    var sendBtn = document.getElementById('sendBtn');
    if (!saisie || !sendBtn) return;
    var pret = saisie.value.trim().length > 0 || aPiecesJointes();
    sendBtn.classList.toggle('compagnon-pret', pret);
  }

  function construireInterface(){
    var chatMain = document.querySelector('#page-chat .chat-main');
    var chatContainer = document.getElementById('chatContainer');
    var inputArea = document.getElementById('mainInputArea');
    if (!chatMain || !chatContainer || !inputArea) return;

    /* 1. En-tete compagnon flottant (logo LaRuche + pilule + appel + outils discrets). */
    if (!document.getElementById('compagnonHeader')) {
      var entete = document.createElement('header');
      entete.id = 'compagnonHeader';
      entete.className = 'compagnon-header';
      entete.innerHTML = ''
        + '<div class="compagnon-outils">'
        +   '<button type="button" class="compagnon-cercle-sm" id="compagnonNouveau"'
        +     ' title="' + esc(t('compagnon.nouvelle', 'New conversation')) + '"'
        +     ' aria-label="' + esc(t('compagnon.nouvelle', 'New conversation')) + '">'
        +     '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">'
        +       '<path d="M12 20h9"></path>'
        +       '<path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4 12.5-12.5z"></path>'
        +     '</svg>'
        +   '</button>'
        +   '<button type="button" class="compagnon-cercle-sm" id="compagnonHistorique"'
        +     ' title="' + esc(t('compagnon.historique', 'Conversation history')) + '"'
        +     ' aria-label="' + esc(t('compagnon.historique', 'Conversation history')) + '">'
        +     '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">'
        +       '<circle cx="12" cy="12" r="9"></circle>'
        +       '<polyline points="12 7 12 12 15.5 14"></polyline>'
        +     '</svg>'
        +   '</button>'
        +   '<button type="button" class="compagnon-cercle-sm" id="compagnonAgrandir"'
        +     ' title="' + esc(t('compagnon.agrandir', 'Open full window')) + '"'
        +     ' aria-label="' + esc(t('compagnon.agrandir', 'Open full window')) + '">'
        +     '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">'
        +       '<polyline points="15 3 21 3 21 9"></polyline>'
        +       '<line x1="10" y1="14" x2="21" y2="3"></line>'
        +       '<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"></path>'
        +     '</svg>'
        +   '</button>'
        + '</div>'
        + '<button type="button" class="compagnon-identite" id="compagnonIdentite">'
        +   '<div class="compagnon-avatar">' + svgLogoRuche() + '</div>'
        +   '<div class="compagnon-pilule">'
        +     '<span class="compagnon-point" aria-hidden="true"></span>'
        +     '<span class="compagnon-nom">' + esc(t('compagnon.nom', 'LaRuche')) + '</span>'
        +   '</div>'
        + '</button>'
        + '<div class="compagnon-actions-droite">'
        +   '<button type="button" class="compagnon-cercle-sm compagnon-epingle" id="compagnonEpingle"'
        +     ' aria-pressed="false"'
        +     ' title="' + esc(t('compagnon.epingler', 'Pin conversation on top')) + '"'
        +     ' aria-label="' + esc(t('compagnon.epingler', 'Pin conversation on top')) + '">'
        +     '<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">'
        +       '<line x1="12" y1="17" x2="12" y2="22"></line>'
        +       '<path d="M5 17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.68V6a3 3 0 1 0-6 0v4.68a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24Z"></path>'
        +     '</svg>'
        +   '</button>'
        +   '<button type="button" class="compagnon-appel" id="compagnonAppel"'
        +     ' title="' + esc(t('compagnon.appeler', 'Call LaRuche (voice mode)')) + '"'
        +     ' aria-label="' + esc(t('compagnon.appeler', 'Call LaRuche (voice mode)')) + '">'
        +     '<svg width="20" height="20" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">'
        +       '<path d="M22 16.92v3a2 2 0 0 1-2.18 2 19.79 19.79 0 0 1-8.63-3.07 19.5 19.5 0 0 1-6-6 19.79 19.79 0 0 1-3.07-8.67A2 2 0 0 1 4.11 2h3a2 2 0 0 1 2 1.72 12.84 12.84 0 0 0 .7 2.81 2 2 0 0 1-.45 2.11L8.09 9.91a16 16 0 0 0 6 6l1.27-1.27a2 2 0 0 1 2.11-.45 12.84 12.84 0 0 0 2.81.7A2 2 0 0 1 22 16.92z"></path>'
        +     '</svg>'
        +   '</button>'
        + '</div>';
      chatMain.insertBefore(entete, chatContainer);

      /* Panneau deroulant d'historique des conversations */
      var histMenu = document.createElement('div');
      histMenu.id = 'compagnonHistMenu';
      histMenu.className = 'compagnon-hist-menu';
      histMenu.setAttribute('role', 'dialog');
      histMenu.setAttribute('aria-label', t('compagnon.historique', 'Conversation history'));
      histMenu.innerHTML = ''
        + '<div class="compagnon-hist-head">'
        +   '<input type="search" id="compagnonHistRecherche" class="compagnon-hist-recherche"'
        +     ' placeholder="' + esc(t('compagnon.rechercher', 'Filter conversations...')) + '" autocomplete="off" spellcheck="false">'
        + '</div>'
        + '<div class="compagnon-hist-liste" id="compagnonHistListe"></div>';
      chatMain.appendChild(histMenu);

      var histRecherche = document.getElementById('compagnonHistRecherche');
      histRecherche.addEventListener('input', function(){
        peindreListeHistorique(this.value);
      });

      var btnHist = document.getElementById('compagnonHistorique');
      btnHist.addEventListener('click', function(e){
        e.stopPropagation();
        if (histOuvert) fermerHistorique();
        else ouvrirHistorique();
      });

      document.addEventListener('click', function(e){
        if (!histOuvert) return;
        if (!histMenu.contains(e.target) && e.target !== btnHist && !btnHist.contains(e.target)) {
          fermerHistorique();
        }
      });

      var btnIdentite = document.getElementById('compagnonIdentite');
      btnIdentite.addEventListener('click', function(){
        fermerHistorique();
        if (deplie) replier();
        else deplier(true);
      });

      var btnNouveau = document.getElementById('compagnonNouveau');
      btnNouveau.addEventListener('click', function(){
        derniereSessionChargee = true;
        if (window.LaRuche && LaRuche.Chat && LaRuche.Chat.newSession) {
          LaRuche.Chat.newSession();
        }
        replier();
        auFocus();
      });

      var btnAgrandir = document.getElementById('compagnonAgrandir');
      btnAgrandir.addEventListener('click', function(){
        fermerHistorique();
        if (window.__LARUCHE_BUREAU__) {
          signalBureau('ouvrir-principale');
        } else {
          location.href = '/#chat';
        }
      });

      var btnEpingle = document.getElementById('compagnonEpingle');
      btnEpingle.addEventListener('click', function(){
        epingle = !epingle;
        btnEpingle.classList.toggle('active', epingle);
        btnEpingle.setAttribute('aria-pressed', epingle ? 'true' : 'false');
        var lbl = epingle
          ? t('compagnon.desepingler', 'Unpin conversation')
          : t('compagnon.epingler', 'Pin conversation on top');
        btnEpingle.title = lbl;
        btnEpingle.setAttribute('aria-label', lbl);
        var outils = btnEpingle.parentElement;
        if (outils) outils.classList.toggle('avec-epingle', epingle);
        signalBureau('epingle?actif=' + (epingle ? '1' : '0'));
      });

      var btnAppel = document.getElementById('compagnonAppel');
      btnAppel.addEventListener('click', function(){
        fermerHistorique();
        if (window.LaRuche && LaRuche.Voice && LaRuche.Voice.openVoiceMode) {
          LaRuche.Voice.openVoiceMode();
        }
        planifierSync();
      });
    }

    /* 2. Zone de saisie en capsule arrondie (integre l'apercu des pieces jointes au-dessus). */
    var saisie = document.getElementById('userInput');
    var sendBtn = document.getElementById('sendBtn');
    var stopBtn = document.getElementById('stopBtn');
    var micBtn = document.getElementById('micBtn');
    var fileInput = document.getElementById('fileInput');
    var pj = document.getElementById('attachmentPreview');

    if (!document.getElementById('compagnonComposer')) {
      var composer = document.createElement('div');
      composer.id = 'compagnonComposer';
      composer.className = 'compagnon-composer';
      chatMain.insertBefore(composer, inputArea);
      if (pj) composer.appendChild(pj);
      composer.appendChild(inputArea);
    }

    if (saisie) {
      saisie.placeholder = t('compagnon.placeholder', 'Send a message');
      saisie.addEventListener('input', function(){
        majEtatEnvoi();
        planifierSync();
      });
    }

    if (!document.getElementById('compagnonJoindre') && saisie) {
      var btnPlus = document.createElement('button');
      btnPlus.type = 'button';
      btnPlus.id = 'compagnonJoindre';
      btnPlus.className = 'compagnon-plus';
      btnPlus.title = t('compagnon.joindre', 'Attach a file');
      btnPlus.setAttribute('aria-label', t('compagnon.joindre', 'Attach a file'));
      btnPlus.innerHTML = '<svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><line x1="12" y1="5" x2="12" y2="19"></line><line x1="5" y1="12" x2="19" y2="12"></line></svg>';
      btnPlus.addEventListener('click', function(){
        if (!fileInput) return;
        verrouDialogue = true;
        definirVerrou(true);
        fileInput.click();
        window.addEventListener('focus', function liberation(){
          window.removeEventListener('focus', liberation);
          setTimeout(function(){
            verrouDialogue = false;
            planifierSync();
          }, 300);
        });
      });
      inputArea.insertBefore(btnPlus, saisie);
    }

    if (micBtn && sendBtn) {
      micBtn.classList.add('compagnon-micro');
      micBtn.setAttribute('aria-label', t('compagnon.micro', 'Voice dictation'));
      micBtn.innerHTML = '<svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3z"></path><path d="M19 10v2a7 7 0 0 1-14 0v-2"></path><line x1="12" y1="19" x2="12" y2="22"></line></svg>';
      inputArea.insertBefore(micBtn, sendBtn);
    }

    if (sendBtn) {
      sendBtn.classList.add('compagnon-envoyer');
      sendBtn.title = t('compagnon.envoyer', 'Send');
      sendBtn.setAttribute('aria-label', t('compagnon.envoyer', 'Send'));
      sendBtn.innerHTML = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><line x1="12" y1="19" x2="12" y2="5"></line><polyline points="5 12 12 5 19 12"></polyline></svg>';
    }

    if (stopBtn) {
      stopBtn.classList.add('compagnon-arreter');
      stopBtn.title = t('compagnon.arreter', 'Stop generation');
      stopBtn.setAttribute('aria-label', t('compagnon.arreter', 'Stop generation'));
      stopBtn.innerHTML = '<svg width="13" height="13" viewBox="0 0 24 24" fill="currentColor"><rect x="5" y="5" width="14" height="14" rx="3"></rect></svg>';
    }

    /* 3. Depliage fluide au scroll / geste trackpad sur la bulle compacte. */
    chatMain.addEventListener('wheel', function(e){
      if (histOuvert) return;
      if (!deplie && Math.abs(e.deltaY) > 3) {
        e.preventDefault();
        deplier(true);
      }
    }, { passive: false });

    /* 4. Observateurs pour deplier a l'envoi d'un message et adapter la hauteur. */
    var dernierNbMessages = nombreMessages();
    var obsChat = new MutationObserver(function(){
      var n = nombreMessages();
      if (n > dernierNbMessages && n > 0) {
        deplie = true;
      }
      dernierNbMessages = n;
      majEtatEnvoi();
      planifierSync();
    });
    obsChat.observe(chatContainer, { childList: true });

    if (pj) {
      var obsPj = new MutationObserver(function(){
        var composerEl = document.getElementById('compagnonComposer');
        if (composerEl) composerEl.classList.toggle('avec-pj', aPiecesJointes());
        majEtatEnvoi();
        planifierSync();
      });
      obsPj.observe(pj, { childList: true, attributes: true, attributeFilter: ['style'] });
    }

    var ov = document.getElementById('voiceModeOverlay');
    if (ov) {
      var obsVocal = new MutationObserver(planifierSync);
      obsVocal.observe(ov, { attributes: true, attributeFilter: ['class'] });
    }

    if (stopBtn) {
      var obsStop = new MutationObserver(planifierSync);
      obsStop.observe(stopBtn, { attributes: true, attributeFilter: ['style'] });
    }

    document.addEventListener('keydown', function(e){
      if (e.key === 'Escape') {
        if (histOuvert) {
          fermerHistorique();
          auFocus();
          return;
        }
        if (estVocalOuvert()) {
          if (window.LaRuche && LaRuche.Voice && LaRuche.Voice.closeVoiceMode) {
            LaRuche.Voice.closeVoiceMode();
          }
          planifierSync();
          return;
        }
        signalBureau('masquer');
      } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'n') {
        e.preventDefault();
        derniereSessionChargee = true;
        if (window.LaRuche && LaRuche.Chat && LaRuche.Chat.newSession) {
          LaRuche.Chat.newSession();
        }
        replier();
        auFocus();
      }
    });

    majEtatEnvoi();
    synchroniserEtat();
  }

  function auFocus(){
    if (!actif) return;
    synchroniserEtat();
    var saisie = document.getElementById('userInput');
    if (saisie) {
      setTimeout(function(){ saisie.focus(); }, 30);
    }
  }

  function init(){
    if (!actif) return;
    document.documentElement.classList.add('mode-compagnon');
    if (window.__LARUCHE_BUREAU__ && window.__LARUCHE_MACOS__ === false) {
      document.documentElement.classList.add('compagnon-opaque');
    }
    document.body.classList.add('mode-compagnon');
    document.body.classList.remove('feed-docked', 'feed-au-bord', 'lr-dock-ouvert', 'lr-split');
    var feedOv = document.getElementById('feedDrawerOverlay');
    if (feedOv) feedOv.remove();
    var feedDr = document.getElementById('feedDrawer');
    if (feedDr) feedDr.remove();
    var pageChat = document.getElementById('page-chat');
    if (pageChat) pageChat.classList.add('active');
    construireInterface();
    auFocus();
  }

  window.LaRuche = window.LaRuche || {};
  window.LaRuche.Compagnon = {
    actif: actif,
    init: init,
    auFocus: auFocus,
    deplier: deplier,
    replier: replier
  };
})();
