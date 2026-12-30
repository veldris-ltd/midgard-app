// The Midgard installer's browser wizard. It asks; mg-install installs.
//
// The screens are today's installer's, in the same order. Each gathers answers (the
// keys of deploy/installer/answers.example); the server checks them (engine.validate)
// and starts `mg-install --answers`, and this page follows the engine's events. No data
// the server sends is ever parsed as HTML: every text goes in with textContent. [RC-33]
"use strict";

(() => {
  // ---- the token: from the link's fragment, kept for this tab only ----------------------
  let token = "";
  try {
    token = (location.hash || "").slice(1) || sessionStorage.getItem("mg-wizard") || "";
    if (location.hash) {
      sessionStorage.setItem("mg-wizard", token);
      history.replaceState(null, "", location.pathname);
    }
  } catch (e) { /* storage off: the token stays in memory */ }

  if (matchMedia("(prefers-color-scheme: light)").matches) document.body.classList.add("mode-light");

  // ---- tiny DOM helpers -------------------------------------------------------------------
  function h(tag, attrs, ...children) {
    const el = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v === undefined || v === null || v === false) continue;
      // A boolean attribute is there or not: never "0" or "" (either would still count).
      if ((k === "disabled" || k === "checked" || k === "hidden" || k === "open") && !v) continue;
      if (k === "class") el.className = v;
      else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
      else if (v === true) el.setAttribute(k, "");
      else el.setAttribute(k, String(v));
    }
    for (const c of children.flat()) {
      if (c === null || c === undefined || c === false) continue;
      el.append(c instanceof Node ? c : document.createTextNode(String(c)));
    }
    return el;
  }
  const $ = (id) => document.getElementById(id);

  async function api(method, path, body) {
    const init = { method, headers: { Authorization: "Bearer " + token }, cache: "no-store" };
    if (body !== undefined) {
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    const res = await fetch(path, init);
    let data = {};
    try { data = await res.json(); } catch (e) { /* an empty body */ }
    if (!res.ok && res.status !== 422) throw new Error(data.error || "The wizard's server answered " + res.status + ".");
    return data;
  }

  // ---- state --------------------------------------------------------------------------------
  const S = {
    cat: null,          // mg-install describe
    answers: {},        // KEY -> value, as an answers file
    password: "", password2: "",
    screen: "welcome",
    visited: new Set(["welcome"]),
    run: null, next: 0, steps: [], timer: null,
    report: null, reporting: false,
    mode: "new",        // new, repair, change
  };
  const GROUPS = { problem: "Problems", compromise: "Signs of compromise", baseline: "Hardening baseline" };
  const SCREENS = [
    ["welcome", "Welcome"], ["server", "Server"], ["use", "Use"], ["products", "Products"],
    ["model", "AI and access"], ["data", "Data and feeds"], ["people", "People"],
    ["hardening", "Hardening"], ["review", "Review"], ["install", "Install"],
  ];
  const A = (k) => S.answers[k] ?? "";
  const set = (k, v) => { S.answers[k] = v; };
  const words = (k) => A(k).split(/\s+/).filter(Boolean);
  const has = (c) => words("COMPONENTS").includes(c);
  const profile = () => (S.cat?.profiles || []).find((p) => p.id === A("PROFILE"));
  const hostFails = () => (S.cat?.host?.checks || []).filter((c) => c.status === "fail");

  function defaults(pid) {
    const p = (S.cat.profiles || []).find((x) => x.id === pid) || {};
    return {
      INSTALL_DIR: S.answers.INSTALL_DIR || S.cat.default_dir || "/opt/midgard",
      PROFILE: pid, COMPONENTS: (p.components || []).join(" "), MODEL: p.model || "granite",
      CONSOLE: "yes", OPERATOR: S.answers.OPERATOR || "", OPERATOR_TOTP: "yes",
      ADMIN_1: S.answers.ADMIN_1 || "", ADMIN_2: S.answers.ADMIN_2 || "", SECURITY_OFFICER: S.answers.SECURITY_OFFICER || "",
      FEEDS: (p.feeds || []).join(" "),
      INSTALL_DOCKER: S.cat.server.docker ? "no" : "yes", INSTALL_PYTHON: "no",
      HOST_CHECKS_REVIEWED: S.answers.HOST_CHECKS_REVIEWED || "no",
      HARDEN: S.answers.HARDEN ?? (S.cat.hardening || []).filter((m) => m.status === "ready").map((m) => m.id).join(" "),
      HARDEN_REBOOT_TIME: S.answers.HARDEN_REBOOT_TIME || "",
      TWO_PERSON_APPROVALS: p.two_person || "no",
      PUBLISH_ON: "no", PUBLISH_CERTIFICATE: "letsencrypt",
    };
  }

  // In Midgard's own Linux on a Mac or PC (describe's `hosted`), started by a Midgard app:
  // the same screens, with no SSH tunnel to speak of.
  const hosted = () => Boolean(S.cat && S.cat.hosted);

  // ---- the frame ------------------------------------------------------------------------------
  function frame() {
    const order = SCREENS.map(([id]) => id);
    const at = order.indexOf(S.screen);
    $("steps").replaceChildren(...SCREENS.map(([id, title], i) => {
      const reachable = S.visited.has(id) && !S.run && id !== "install";
      return h("li", { class: id === S.screen ? "current" : i < at ? "done" : "" },
        h("button", { type: "button", disabled: !reachable || id === S.screen, onclick: () => go(id), "aria-current": id === S.screen ? "step" : null }, title));
    }));
    if (S.cat) {
      const src = S.cat.release ? `release ${S.cat.release.version}` : "from this checkout";
      $("where").textContent = `${S.cat.server.hostname || "this server"} · ${S.cat.server.os} · ${src}`;
      $("steps-foot").textContent = `mg-install ${S.cat.installer}`;
    }
  }

  function go(id) {
    S.screen = id;
    S.visited.add(id);
    render();
    $("main").focus();
    $("main").scrollTop = 0;
  }

  function screen(eyebrow, title, lede, ...body) {
    return h("section", { class: "screen" },
      h("div", { class: "eyebrow" }, eyebrow),
      h("h1", {}, title),
      lede ? h("p", { class: "lede" }, lede) : null,
      ...body);
  }

  function actions(back, next, nextLabel = "Continue", nextDisabled = false) {
    return h("div", { class: "actions" },
      back ? h("button", { class: "btn", type: "button", onclick: () => go(back) }, "Back") : null,
      h("span", { class: "spacer" }),
      next ? h("button", { class: "btn primary", type: "button", disabled: Boolean(nextDisabled), onclick: typeof next === "function" ? next : () => go(next) }, nextLabel) : null);
  }

  function render() {
    frame();
    const view = { welcome, server, use, products, model, data, people, hardening, review, install }[S.screen];
    $("main").replaceChildren(view());
  }

  function fail(message) {
    $("main").replaceChildren(screen("Midgard installer", "The wizard cannot continue",
      null, h("div", { class: "alert bad" }, message)));
  }

  // ---- 1. welcome -------------------------------------------------------------------------------
  function welcome() {
    const c = S.cat;
    const inst = c.install;
    const body = [];
    body.push(h("div", { class: "facts" },
      fact("Installs", c.release ? `Signed release ${c.release.version}, verified by mg-verify` : "From this source checkout, built on the server"),
      fact("Server", `${c.server.os} · ${c.server.arch}`),
      fact("Size", c.server.tier_name)));
    if (inst && inst.status === "orphaned") {
      body.push(h("div", { class: "alert warn" },
        `Midgard's Docker volumes are on this server, but ${inst.dir}/install.env, which says what made them, is not. `,
        "Installing over them keeps their data, and their users and keys, only with the same use as before. To start clean instead, remove the volumes named midgard_* first (docker volume ls)."));
    } else if (inst && inst.status) {
      const up = inst.upgrade_to;
      body.push(h("div", { class: "panel" },
        h("h2", {}, "Midgard is already installed here"),
        h("p", { class: "small muted" }, `${inst.dir} · ${inst.profile} · ${(inst.components || []).join(", ") || "core only"} · ${inst.source || ""} · ${inst.status}${inst.installed_at ? " · " + inst.installed_at : ""}`),
        h("div", { class: "cards" },
          up ? choice(`Upgrade to ${up}`, `From ${inst.source}. A checked backup of every volume first; if any step or check fails, the backup and ${inst.source} are put back.`, () => startRepair())
             : choice("Check and repair", "The same choices, with every step checked again and anything missing put right. Data is kept.", () => startRepair()),
          choice("Change the choices", up ? `Products, feeds, the AI model or the console, and the upgrade to ${up} with its backup. Data is kept.` : "Products, feeds, the AI model or the console. Data is kept.", () => startChange()),
          choice("Leave it as it is", "Close the wizard. Nothing on the server changes.", () => closeWizard()))));
      body.push(servicesPanel(inst), historyPanel(inst));
      return screen("Welcome", up ? "Upgrade Midgard on this server" : "Install Midgard on this server",
        "Midgard is already here. Choose what to do with it.", ...body);
    }
    body.push(h("p", { class: "muted small" },
      "The next screens check the server, then ask what Midgard is for, which products to add, the AI model, the data, and the first people to sign in. Nothing on the server changes until you choose Install on the last screen."));
    body.push(actions(null, "server", "Start"));
    return screen("Welcome", "Install Midgard on this server",
      "The enclosure, the products you choose and sample data, set up and checked, on this server's loopback address only.", ...body);
  }

  // ---- an install found: its services, its history, its logs ---------------------------
  function servicesPanel(inst) {
    const list = inst.services || [];
    if (!list.length) return null;
    const healthy = list.filter((x) => x.state === "running" && (!x.health || x.health === "healthy")).length;
    return h("div", { class: "panel" },
      h("h2", {}, "Services"),
      h("p", { class: "small muted" }, "Each service re-verifies its signed audit ledger, its certificate and its revocation list when it starts, and refuses to start if anything is wrong: running and healthy is that check passing."),
      h("div", { class: healthy === list.length ? "alert ok small" : "alert bad small" },
        healthy === list.length ? `All ${list.length} services are running and healthy.` : `${list.length - healthy} of ${list.length} services are not running and healthy: read their logs.`),
      h("ul", { class: "checks" }, list.map((x) => {
        const good = x.state === "running" && (!x.health || x.health === "healthy");
        return h("li", { class: good ? "pass" : "fail" },
          h("span", { class: "mark" }, good ? "✓" : "✗"),
          h("span", {}, h("strong", {}, x.name), ` — ${x.state}${x.health ? ", " + x.health : ""}${x.started && x.state === "running" ? ", since " + x.started.slice(0, 19).replace("T", " ") : ""} `,
            h("button", { class: "linkish", type: "button", onclick: () => showLog(x.name) }, "Log")));
      })));
  }

  function historyPanel(inst) {
    const hist = inst.history;
    if (!hist) return null;
    const rows = [...(hist.records || [])].reverse().slice(0, 20);
    return h("div", { class: "panel" },
      h("h2", {}, "Installer history"),
      hist.ok ? h("div", { class: "alert ok small" }, `Every record follows the one before it${hist.anchored ? ", and matches what the system journal saw written" : ""}.`)
              : h("div", { class: "alert bad small", role: "alert" }, "The history does not hold:", h("ul", {}, hist.problems.map((p) => h("li", {}, p)))),
      rows.length ? h("table", { class: "review" }, h("tbody", {}, rows.map((r) => h("tr", {},
        h("th", { scope: "row" }, `${r.seq}. ${(r.time || "").slice(0, 16).replace("T", " ")}`),
        h("td", {}, `${r.action} by ${r.user}: ${r.result}${r.from && r.to && r.from !== r.to ? ` (${r.from} → ${r.to})` : r.to ? ` (${r.to})` : ""}${r.failed_step ? ` — stopped at ${r.failed_step}` : ""}`))))) : h("p", { class: "small muted" }, "No run recorded yet."));
  }

  async function showLog(service) {
    const m = $("modal");
    m.hidden = false;
    const close = h("button", { class: "btn", type: "button", onclick: () => { m.replaceChildren(); m.hidden = true; } }, "Close");
    const pre = h("pre", { class: "log tall" }, "Reading…");
    m.replaceChildren(h("div", { class: "modal-box wide", role: "dialog", "aria-modal": "true", "aria-label": `${service} log` },
      h("div", { class: "eyebrow" }, "Service log"), h("h2", {}, service), pre,
      h("div", { class: "actions" }, h("span", { class: "spacer" }), close)));
    close.focus();
    try {
      const r = await api("GET", `/api/logs?service=${encodeURIComponent(service)}`);
      pre.textContent = r.log || "(empty)";
      pre.scrollTop = pre.scrollHeight;
    } catch (e) { pre.textContent = e.message; }
  }

  function choice(title, text, onclick) {
    return h("button", { class: "card", type: "button", onclick }, h("h3", {}, title), h("p", {}, text));
  }
  function fact(k, v) { return h("dl", { class: "fact" }, h("dt", {}, k), h("dd", {}, v || "—")); }

  function fromInstall() {
    const inst = S.cat.install;
    S.answers = Object.assign(defaults(inst.profile), {
      INSTALL_DIR: inst.dir, PROFILE: inst.profile, COMPONENTS: (inst.components || []).join(" "),
      MODEL: inst.model || "granite", CONSOLE: inst.console || "yes", FEEDS: (inst.feeds || []).join(" "),
      OPERATOR: inst.operator || "", OPERATOR_TOTP: inst.operator_totp || "yes",
      ADMIN_1: inst.admin_1 || "", ADMIN_2: inst.admin_2 || "", SECURITY_OFFICER: inst.security_officer || "", SAMPLES_ZIP: inst.samples_zip || "",
      HARDEN: "",  // a repair hardens nothing unless asked on the Hardening screen
      TWO_PERSON_APPROVALS: inst.two_person || "no",
    });
    const pub = S.cat.publish;
    if (pub && pub.published) {
      // Published already: kept as it is (publishing the same domain again changes nothing).
      Object.assign(S.answers, { PUBLISH_ON: "yes", PUBLISH_DOMAIN: pub.domain, PUBLISH_CERTIFICATE: pub.certificate,
        PUBLISH_CERT_FILE: pub.cert, PUBLISH_KEY_FILE: pub.key, PUBLISH_ACME_TOS: "yes",
        PUBLISH_MICROSOFT: inst.microsoft || "no" });
    }
  }
  function startRepair() { S.mode = "repair"; fromInstall(); SCREENS.forEach(([id]) => S.visited.add(id)); go("review"); }
  function startChange() { S.mode = "change"; fromInstall(); go("server"); }

  // ---- 2. server ----------------------------------------------------------------------------------
  function server() {
    const c = S.cat;
    const s = c.server;
    const checks = c.checks || [];
    const fails = hostFails();
    const host = c.host;
    const body = [
      h("div", { class: "facts" },
        fact("Operating system", s.os), fact("Processor", `${s.cpus} cores${s.cpu_model ? " · " + s.cpu_model : ""}`),
        fact("Memory", `${s.ram_gb} GB`), fact("Free disk for images", `${s.disk_free_gb} GB`),
        fact("GPU", s.gpu ? `${s.gpu}${s.gpu_mem ? " · " + s.gpu_mem : ""}` : "none found"),
        fact("Docker", s.docker ? `${s.docker}${s.compose ? " · compose " + s.compose : ""}` : "not installed"),
        fact("Python", s.python || "not installed"), fact("Sizing tier", s.tier_name)),
      h("div", { class: "panel" }, h("h2", {}, "Server check"),
        h("ul", { class: "checks" }, checks.map((k) => h("li", { class: k.level },
          h("span", { class: "mark", "aria-label": k.level }, { ok: "✓", warn: "!", bad: "✗" }[k.level] || "·"), h("span", {}, k.text))))),
    ];
    if (!s.docker) {
      body.push(toggle("INSTALL_DOCKER", "Install Docker Engine and the Compose plugin from Docker's own package repository",
        s.plesk ? "On a Plesk server you may prefer to install Docker through Plesk (Extensions, Docker)." : null));
    }
    if (host) {
      const groups = {};
      for (const k of host.checks || []) (groups[k.group] = groups[k.group] || []).push(k);
      body.push(h("div", { class: "panel" },
        h("h2", {}, "Host checks"),
        h("p", { class: "small muted" }, "Read-only checks for problems and signs of compromise. A sign of compromise is an indicator, not proof."),
        ...Object.entries(groups).map(([g, list]) => h("div", {},
          h("div", { class: "eyebrow" }, GROUPS[g] || g),
          h("ul", { class: "checks" }, list.map((k) => h("li", { class: k.status },
            h("span", { class: "mark", "aria-label": k.status }, { pass: "✓", warn: "!", fail: "✗", skip: "–" }[k.status] || "·"),
            h("span", {}, k.title,
              k.detail ? h("span", { class: "detail" }, k.detail) : null,
              k.advice && k.status !== "pass" ? h("span", { class: "advice" }, k.advice) : null)))))),
        h("div", { class: "actions" },
          h("button", { class: "btn", type: "button", disabled: S.reporting, onclick: fullReport },
            S.reporting ? "Running every check…" : "Run every check and write the report"),
          S.report ? h("span", { class: "small muted" }, S.report.path ? `Written to ${S.report.path}` : "The report could not be written.") : null)));
      if (S.report?.report) {
        const more = (S.report.report.checks || []).filter((k) => k.status !== "pass");
        body.push(h("div", { class: more.length ? "alert warn" : "alert ok" },
          more.length ? `The full report found ${more.length} item(s) to look at:` : "Every check in the full report passed.",
          more.length ? h("ul", {}, more.map((k) => h("li", {}, `${k.title}: ${k.detail || k.status}`))) : null));
      }
    }
    if (fails.length) {
      body.push(h("div", { class: "alert bad" }, `${fails.length} host check(s) failed. The install stops on them unless you have looked into each.`));
      body.push(toggle("HOST_CHECKS_REVIEWED", "I have looked into each failed check. Continue the install."));
    }
    const blocked = c.blocking;
    if (blocked) body.push(h("div", { class: "alert bad" }, "This server cannot run Midgard until the items marked ✗ are fixed. Fix them, then reload this page."));
    const missing = !s.docker && A("INSTALL_DOCKER") !== "yes";
    const unreviewed = fails.length && A("HOST_CHECKS_REVIEWED") !== "yes";
    body.push(actions("welcome", "use", "Continue", blocked || missing || unreviewed));
    return screen("Step 2", "The server", "What this server is, and whether it can run Midgard. These checks only read.", ...body);
  }

  async function fullReport() {
    S.reporting = true; render();
    try { S.report = await api("POST", "/api/report", {}); } catch (e) { S.report = { path: null, error: e.message }; }
    S.reporting = false; render();
  }

  function toggle(key, text, hint, locked) {
    const id = "t-" + key;
    return h("label", { class: "toggle", for: id },
      h("input", { type: "checkbox", id, checked: A(key) === "yes", disabled: locked, onchange: (e) => { set(key, e.target.checked ? "yes" : "no"); render(); } }),
      h("span", {}, text, hint ? h("span", { class: "advice small muted" }, " " + hint) : null));
  }

  // ---- 3. use ------------------------------------------------------------------------------------
  function use() {
    const c = S.cat;
    const p = profile();
    const rank = { S: 1, M: 2, G: 3 };
    const body = [h("div", { class: "cards", role: "radiogroup", "aria-label": "Use" }, c.profiles.map((x) =>
      h("button", { class: "card", type: "button", role: "radio", "aria-checked": String(x.id === A("PROFILE")),
        onclick: () => { const keep = S.answers; S.answers = Object.assign(defaults(x.id), { INSTALL_DIR: keep.INSTALL_DIR, OPERATOR: keep.OPERATOR || "", ADMIN_1: keep.ADMIN_1 || "", ADMIN_2: keep.ADMIN_2 || "", SECURITY_OFFICER: keep.SECURITY_OFFICER || "", HOST_CHECKS_REVIEWED: keep.HOST_CHECKS_REVIEWED || "no", INSTALL_DOCKER: keep.INSTALL_DOCKER || defaults(x.id).INSTALL_DOCKER }); render(); } },
        h("h3", {}, x.title), h("p", {}, x.summary))))];
    if (p) {
      const small = (rank[c.server.tier] || 0) < (rank[p.tier] || 0);
      body.push(h("div", { class: "panel" },
        h("h2", {}, "Guidance for this use"),
        h("ul", { class: "notes" }, p.notes.map((n) => h("li", {}, n))),
        h("p", { class: "small muted" }, `Designed for tier ${p.tier_name}. ${p.totp === "required" ? "Every user needs an authenticator code." : ""} ${p.admins >= 2 ? "Two administrators are created for dual control." : ""}`)));
      if (small) body.push(h("div", { class: "alert warn" }, `This server is tier ${c.server.tier || "below S"}; this use is designed for tier ${p.tier}. It will install, but may be slow under load.`));
      if (c.install && c.install.profile && c.install.profile !== p.id) {
        body.push(h("div", { class: "alert bad" }, `This server's enclosure was made for ${c.install.profile}. Changing the use starts a new enclosure and deletes the old users, keys and data.`));
        body.push(toggle("FRESH_CONFIRM", "Start a fresh enclosure for this use, deleting the old one."));
      }
    }
    const freshNeeded = p && c.install && c.install.profile && c.install.profile !== p.id && A("FRESH_CONFIRM") !== "yes";
    body.push(actions("server", "products", "Continue", !p || freshNeeded));
    return screen("Step 3", "What will you use Midgard for?", "Each use brings a starter schema, its policy, recommended products and security settings. You can change the products next.", ...body);
  }

  // ---- 4. products -------------------------------------------------------------------------------
  function products() {
    const cards = [h("div", { class: "card product p-core", role: "checkbox", "aria-checked": "true", "aria-disabled": "true" },
      h("span", { class: "tag" }, "Always"), h("h3", {}, "Midgard"),
      h("p", {}, "The enclosure: identity, the object fabric, policy and the signed audit ledger."))];
    for (const c of S.cat.components) {
      const on = has(c.id);
      const rec = (profile()?.components || []).includes(c.id);
      cards.push(h("button", { class: `card product p-${c.id}`, type: "button", role: "checkbox", "aria-checked": String(on),
        onclick: () => {
          const list = words("COMPONENTS").filter((x) => x !== c.id);
          if (!on) list.push(c.id);
          set("COMPONENTS", S.cat.components.map((x) => x.id).filter((x) => list.includes(x)).join(" "));
          if (c.id === "heimdall" && on) set("FEEDS", "");
          render();
        } },
        rec ? h("span", { class: "tag" }, "Recommended") : null,
        h("h3", {}, c.title), h("p", {}, c.description)));
    }
    return screen("Step 4", "Products", "Midgard, the core, is always installed. Add the products you need.",
      h("div", { class: "cards" }, cards), actions("use", "model"));
  }

  // ---- 5. AI and access ----------------------------------------------------------------------------
  function model() {
    const body = [];
    if (has("mimir")) {
      body.push(h("div", { class: "panel" }, h("h2", {}, "Mimir's model"),
        h("div", { class: "cards" },
          radioCard("MODEL", "granite", "Granite 3.3 2B", "A real model on the CPU, fetched from Hugging Face, checked against its pinned digest and signed for this enclosure."),
          radioCard("MODEL", "reference", "Reference", "Fixed answers, for testing the wiring only. Not a model.")),
        A("MODEL") === "granite" ? field("MODEL_FILE", "A Granite GGUF already on this server (optional)", "For a server that cannot reach huggingface.co: its absolute path.") : null));
    } else {
      body.push(h("p", { class: "muted" }, "Mimir is not chosen, so no AI model is installed."));
    }
    body.push(h("div", { class: "panel" }, h("h2", {}, "The web console"),
      toggle("CONSOLE", "Serve the web console on 127.0.0.1:5173", (hosted() ? "Reached from this computer." : "Reached through the same SSH tunnel as this wizard.") + " Its own headers allow nothing but this server's gateway.")));
    body.push(access());
    return screen("Step 5", "AI and access", null, ...body, actions("products", "data"));
  }

  // How people reach Midgard: the SSH tunnel always; a domain over HTTPS if chosen.
  function access() {
    const on = A("PUBLISH_ON") === "yes";
    const pub = S.cat.publish;
    const parts = [h("h2", {}, "Access"),
      h("p", { class: "small muted" }, hosted()
        ? "Midgard is reached from this computer: nothing is opened to the internet. It can also be published on a domain name over HTTPS. The domain must then reach this computer, which usually needs a change on your router."
        : "Midgard is reached through an SSH tunnel to this server, as this wizard is: nothing is opened to the internet. It can also be published on a domain name over HTTPS, for people who cannot use a tunnel."),
      toggle("PUBLISH_ON", "Also publish Midgard on a domain over HTTPS", "nginx on this server serves the console and the gateway on one https:// address, TLS 1.2 and 1.3 only. The firewall opens 443, and port 80 only while a certificate is issued. sudo mg-install unpublish puts it all back.")];
    if (pub && pub.published) parts.push(h("p", { class: "small" }, `Published now on ${pub.url}` + (pub.certificate_dates && pub.certificate_dates.expires ? `, its certificate valid until ${pub.certificate_dates.expires.slice(0, 10)}.` : ".")));
    if (on) {
      parts.push(h("div", { class: "fields" }, field("PUBLISH_DOMAIN", "Domain name", "Its DNS must point at this server, for example midgard.example.com.")));
      parts.push(h("div", { class: "cards", role: "radiogroup", "aria-label": "Certificate" },
        radioCard("PUBLISH_CERTIFICATE", "letsencrypt", "Let's Encrypt", "Issued and renewed by itself. Port 80 must reach this server from the internet while it is issued and renewed."),
        radioCard("PUBLISH_CERTIFICATE", "own", "Your own certificate", "A certificate and key you already have, as PEM files on this server. You renew it yourself.")));
      if (A("PUBLISH_CERTIFICATE") === "own") {
        parts.push(h("div", { class: "fields" },
          field("PUBLISH_CERT_FILE", "Certificate file", "Its absolute path: the certificate, then its chain."),
          field("PUBLISH_KEY_FILE", "Private key file", "Its absolute path: PEM, with no passphrase. It is copied to a file only root can read.")));
      } else {
        parts.push(h("div", { class: "fields" }, field("PUBLISH_EMAIL", "Email for expiry notices (optional)", "Let's Encrypt writes only if a renewal keeps failing.", "email")));
        parts.push(toggle("PUBLISH_ACME_TOS", "I accept the Let's Encrypt Subscriber Agreement", "At letsencrypt.org/repository. Needed for a Let's Encrypt certificate."));
      }
      parts.push(toggle("PUBLISH_MICROSOFT", "Open the way to sign in with Microsoft 365", "The only thing in Midgard that leaves this server: it reaches login.microsoftonline.com and nothing else. Nobody gets in with it until two administrators add an organisation."));
    }
    return h("div", { class: "panel" }, ...parts);
  }

  function radioCard(key, value, title, text) {
    return h("button", { class: "card", type: "button", role: "radio", "aria-checked": String(A(key) === value), onclick: () => { set(key, value); render(); } },
      h("h3", {}, title), h("p", {}, text));
  }

  function field(key, label, hint, type = "text") {
    const id = "f-" + key;
    return h("div", { class: "field" },
      h("label", { for: id }, label),
      h("input", { type, id, value: A(key), autocomplete: "off", spellcheck: "false", oninput: (e) => set(key, e.target.value.trim()) }),
      hint ? h("span", { class: "hint" }, hint) : null);
  }

  // ---- 6. data and feeds ----------------------------------------------------------------------------
  function data() {
    const body = [h("div", { class: "panel" }, h("h2", {}, "Sample data"),
      h("p", { class: "small muted" }, "The repository's openly licensed sample datasets are loaded for this use. For the full set, give the path of midgard-sample-datasets.zip on this server."),
      field("SAMPLES_ZIP", "The full sample datasets zip (optional)", "An absolute path on this server, for example /root/midgard-sample-datasets.zip."))];
    if (has("heimdall")) {
      const fams = S.cat.feed_families || [];
      body.push(h("div", { class: "panel" }, h("h2", {}, "Heimdall feeds"),
        h("p", { class: "small muted" }, "Recorded feeds to replay into Heimdall's picture, each observation signed by its feed's own identity. A replay is a recording: it does not update."),
        h("div", { class: "cards" }, fams.map((f) => {
          const on = words("FEEDS").includes(f.id);
          return h("button", { class: "card product p-heimdall", type: "button", role: "checkbox", "aria-checked": String(on), disabled: f.present === 0 && !A("SAMPLES_ZIP"),
            onclick: () => { const l = words("FEEDS").filter((x) => x !== f.id); if (!on) l.push(f.id); set("FEEDS", l.join(" ")); render(); } },
            h("h3", {}, f.id[0].toUpperCase() + f.id.slice(1)),
            h("p", {}, `${f.present} of ${f.total} feeds in the open set${f.present < f.total ? "; the rest are in the full zip" : ""}.`));
        }))));
    }
    return screen("Step 6", "Data and feeds", null, ...body, actions("model", "people"));
  }

  // ---- 7. people -------------------------------------------------------------------------------------
  function people() {
    const p = profile() || {};
    const totpLocked = p.totp === "required";
    if (totpLocked) set("OPERATOR_TOTP", "yes");
    const needsPw = !(S.cat.install && S.cat.install.status && S.cat.install.operator === A("OPERATOR"));
    const body = [h("div", { class: "panel" }, h("h2", {}, "The first user"),
      h("div", { class: "fields" },
        field("OPERATOR", "User name", "Lower-case letters, digits, '.', '_' or '-'; for example j.smith."),
        needsPw ? pwField("password", "Password", "At least 12 characters. Sent only to this server, written to a file only root can read, and deleted when the install ends.") : null,
        needsPw ? pwField("password2", "The password again", null) : null),
      toggle("OPERATOR_TOTP", "Require an authenticator code at sign-in", totpLocked ? `${p.title} always requires it.` : "Recommended. The key is shown once during the install.", totpLocked))];
    if ((p.admins || 0) >= 2) {
      body.push(h("div", { class: "panel" }, h("h2", {}, "Administrators, for dual control"),
        h("p", { class: "small muted" }, "Two people who approve administrative changes together. Each gets a passkey file on this server to hand over, then delete with mg-install handed-over."),
        h("div", { class: "fields" }, field("ADMIN_1", "First administrator", null), field("ADMIN_2", "Second administrator", null),
          field("SECURITY_OFFICER", "Security officer (optional)", "Can stand in when an administrator is out of reach, in a time-limited break-glass window. One can't be added after the install."))));
    }
    // Who approves a human-gated action. Every decision needs a fresh authenticator code;
    // the choice is whether the person who asked may approve their own. [NFR-AI-1]
    const two = A("TWO_PERSON_APPROVALS") === "yes";
    body.push(h("div", { class: "panel" }, h("h2", {}, "Approving actions"),
      h("p", { class: "small muted" }, "Some actions are human-gated: someone asks, and a person approves before it runs. Every approval needs a fresh code from the approver's authenticator app. The first user can run and approve actions."),
      h("div", { class: "cards", role: "radiogroup", "aria-label": "Who approves" },
        radioCard("TWO_PERSON_APPROVALS", "no", "One person, with a code", "The person who asked may approve their own request with their authenticator code. Each such approval is marked as self-approved in the audit ledger."),
        radioCard("TWO_PERSON_APPROVALS", "yes", "Two people", "Someone other than the person who asked must approve. You need at least two people who can approve: add them after the install with sudo mg-install add-user.")),
      p.two_person === "yes" ? h("p", { class: "small" }, `Two people is recommended for ${p.title}.`) : null,
      two && A("OPERATOR_TOTP") !== "yes" ? h("div", { class: "alert warn" }, "Approvers need an authenticator: switch on the first user's authenticator code above.") : null));
    return screen("Step 7", "People", "The first person to sign in, the administrators, and who approves actions.", ...body, actions("data", "hardening"));
  }

  function pwField(which, label, hint) {
    const id = "f-" + which;
    return h("div", { class: "field" },
      h("label", { for: id }, label),
      h("input", { type: "password", id, value: S[which], autocomplete: "new-password", oninput: (e) => { S[which] = e.target.value; } }),
      hint ? h("span", { class: "hint" }, hint) : null);
  }

  // ---- 8. hardening ------------------------------------------------------------------------------------
  const STATUS = { ready: ["To do", ""], done: ["Already done", "ok"], blocked: ["Cannot apply", "bad"], unsupported: ["Not here", "warn"] };
  function hardening() {
    const mods = S.cat.hardening;
    if (!mods) {
      return screen("Step 8", "Hardening", null,
        h("div", { class: "alert warn" }, "The hardening plans need the wizard to run as root with Python. Harden later with sudo mg-install harden."),
        actions("people", "review"));
    }
    const cards = mods.map((m) => {
      const on = words("HARDEN").includes(m.id);
      const can = m.status === "ready";
      const [label, cls] = STATUS[m.status] || [m.status, ""];
      return h("div", { class: "panel module" },
        h("div", { class: "module-head" },
          h("label", { class: "toggle", for: "h-" + m.id },
            h("input", { type: "checkbox", id: "h-" + m.id, checked: on && can, disabled: !can,
              onchange: (e) => { const l = words("HARDEN").filter((x) => x !== m.id); if (e.target.checked) l.push(m.id); set("HARDEN", mods.map((x) => x.id).filter((x) => l.includes(x)).join(" ")); render(); } }),
            h("span", {}, h("strong", {}, m.title))),
          h("span", { class: "tag " + cls }, label)),
        h("p", { class: "small" }, m.summary),
        m.why ? h("p", { class: "small muted" }, m.why) : null,
        m.risky && can ? h("div", { class: "alert warn small" }, hosted()
          ? "Reverts by itself five minutes after it is applied, unless you keep it: the install asks."
          : "Reverts by itself five minutes after it is applied, unless you confirm it from a new SSH session: the install shows how.") : null,
        m.changes.length ? h("details", {}, h("summary", {}, `${m.changes.length} change(s), before and after`),
          ...m.changes.map((c) => h("div", { class: "change" },
            h("div", { class: "mono small" }, c.what),
            h("div", { class: "diff" },
              h("pre", { class: "log before" }, String(c.before ?? "")),
              h("pre", { class: "log after" }, String(c.after ?? "")))))) : null,
        m.id === "auto-updates" && on && can ? field("HARDEN_REBOOT_TIME", "Reboot window (optional)", "A time of day like 03:30. Updates that need a reboot reboot then; leave empty to never reboot by itself.") : null);
    });
    return screen("Step 8", "Hardening", "Each module shows exactly what it changes. Every change is recorded: sudo mg-install harden --undo puts it back. Applied last, once Midgard runs.",
      ...cards, actions("people", "review"));
  }

  // ---- 9. review --------------------------------------------------------------------------------------
  let problems = null;
  function review() {
    const p = profile() || {};
    const products = ["Midgard", ...S.cat.components.filter((c) => has(c.id)).map((c) => c.title)].join(", ");
    const rows = [
      ["Use", p.title], ["Products", products],
      has("mimir") ? ["AI model", A("MODEL") === "granite" ? "Granite 3.3 2B" + (A("MODEL_FILE") ? " from " + A("MODEL_FILE") : ", fetched and verified") : "Reference (testing only)"] : null,
      ["Web console", A("CONSOLE") === "yes" ? "Yes, on 127.0.0.1:5173" : "No"],
      ["Sample data", A("SAMPLES_ZIP") || "The open set in the repository"],
      has("heimdall") ? ["Feeds", words("FEEDS").join(", ") || "None"] : null,
      ["First user", `${A("OPERATOR") || "—"}${A("OPERATOR_TOTP") === "yes" ? ", with an authenticator code" : ""}`],
      (p.admins || 0) >= 2 ? ["Administrators", `${A("ADMIN_1") || "—"} and ${A("ADMIN_2") || "—"}`] : null,
      (p.admins || 0) >= 2 ? ["Security officer", A("SECURITY_OFFICER") || "none"] : null,
      !S.cat.server.docker ? ["Docker", A("INSTALL_DOCKER") === "yes" ? "Installed from Docker's repository" : "Not installed"] : null,
      ["Access", A("PUBLISH_ON") === "yes" && A("PUBLISH_DOMAIN") ? `${hosted() ? "This computer" : "SSH tunnel"}, and https://${A("PUBLISH_DOMAIN")}/ with ${A("PUBLISH_CERTIFICATE") === "own" ? "your own certificate" : "a Let's Encrypt certificate"}` : hosted() ? "This computer only" : "SSH tunnel only"],
      ["Approvals", A("TWO_PERSON_APPROVALS") === "yes" ? "Two people, each with an authenticator code" : "The person who asked may approve their own, with an authenticator code"],
      ["Access rules", "Rules a release brings are added once, and recorded. Yours are never changed."],
      ["Hardening", (S.cat.hardening || []).filter((m) => words("HARDEN").includes(m.id)).map((m) => m.title).join(", ") || "None"],
      ["Source", S.cat.release ? `Signed release ${S.cat.release.version}` : "This checkout, built on the server"],
    ].filter(Boolean);
    const body = [
      h("table", { class: "review" }, h("tbody", {}, rows.map(([k, v]) => h("tr", {}, h("th", { scope: "row" }, k), h("td", {}, v))))),
      h("div", { class: "fields" }, field("INSTALL_DIR", "Install folder", "A folder of Midgard's own: absolute, at least two levels deep, its parent owned by root.")),
    ];
    if (S.mode === "repair") body.push(h("div", { class: "alert" }, "Check and repair: every step runs again with these choices; finished steps are checked and skipped, anything missing is put right. Data is kept."));
    if (problems && problems.length) body.push(h("div", { class: "alert bad", role: "alert" }, "Fix these first:", h("ul", {}, problems.map((x) => h("li", {}, x)))));
    body.push(h("p", { class: "small muted" }, "Install starts the work: the server's packages, firewall rule and folders change from here on. It takes 10 to 60 minutes."));
    body.push(actions(S.mode === "repair" ? "welcome" : "hardening", startInstall, "Install"));
    return screen("Step 9", "Review", "Everything Midgard will be set up with.", ...body);
  }

  function answersToSend() {
    const out = {};
    const publish = A("PUBLISH_ON") === "yes";
    const pubKeys = A("PUBLISH_CERTIFICATE") === "own" ? ["PUBLISH_CERT_FILE", "PUBLISH_KEY_FILE"] : ["PUBLISH_EMAIL", "PUBLISH_ACME_TOS"];
    for (const [k, v] of Object.entries(S.answers)) {
      if (k === "FRESH_CONFIRM") continue;
      // Only the answers of the certificate chosen, and none unless publishing.
      if (k.startsWith("PUBLISH_") && !(publish && (k === "PUBLISH_DOMAIN" || k === "PUBLISH_CERTIFICATE" || k === "PUBLISH_MICROSOFT" || pubKeys.includes(k)))) continue;
      if (S.cat.answer_keys.includes(k)) out[k] = String(v ?? "");
    }
    if (A("FRESH_CONFIRM") === "yes") out.FRESH = "DELETE";
    return out;
  }

  async function startInstall() {
    const needsPw = !(S.cat.install && S.cat.install.status && S.cat.install.operator === A("OPERATOR"));
    if (needsPw && S.password !== S.password2) { problems = ["The two passwords differ."]; return render(); }
    const body = { answers: answersToSend(), password: needsPw ? S.password : null };
    try {
      const res = await api("POST", "/api/install", body);
      if (res.problems) { problems = res.problems; return render(); }
    } catch (e) { problems = [e.message]; return render(); }
    S.password = S.password2 = "";
    problems = null;
    S.run = { state: "running" };
    go("install");
    poll();
  }

  // ---- 10. install -------------------------------------------------------------------------------------
  function install() {
    const r = S.run || {};
    const done = r.state === "done", failed = r.state === "failed";
    const items = S.steps.map((s) => h("li", { class: s.state },
      h("span", { class: "mark", "aria-hidden": "true" }, s.state === "running" ? h("span", { class: "spinner" }) : s.state === "done" ? "✓" : "✗"),
      h("span", {}, s.title),
      h("span", { class: "time" }, s.seconds !== undefined ? `${s.seconds}s` : "")));
    const body = [h("ol", { class: "progress", "aria-live": "polite" }, items.length ? items : h("li", { class: "running" }, h("span", { class: "mark" }, h("span", { class: "spinner" })), h("span", {}, "Starting…"), h("span", {})))];
    if (failed) {
      body.unshift(h("div", { class: "alert bad", role: "alert" }, "A step failed. Its end of the log is below; the whole log is install.log in the install folder. Fix the cause, then run mg-install again: finished steps are skipped, so it resumes where it stopped."));
    }
    if (done) {
      body.unshift(h("div", { class: "alert ok", role: "status" }, "Midgard is installed and every check passed."));
    }
    if (S.published) {
      body.unshift(h("div", { class: "alert ok", role: "status" }, "Published: Midgard is on ",
        h("a", { href: S.published, rel: "noreferrer noopener", target: "_blank" }, S.published), hosted() ? ". This computer still reaches it directly." : ". The SSH tunnel keeps working too."));
    }
    if (S.pending) {
      body.unshift(h("div", { class: "alert warn", role: "alert" },
        h("strong", {}, `The ${S.pending.modules} change reverts by itself at ${S.pending.until} unless you confirm it.`),
        ...(hosted() ? [
          h("p", {}, "Keep it if Midgard still works as it should."),
          S.keepError ? h("p", { class: "small" }, S.keepError) : null,
          h("button", { class: "btn", type: "button", onclick: keepHardening }, "Keep this change"),
        ] : [
          h("p", {}, "Open a NEW SSH session to this server now (keep this one open), and run there:"),
          h("pre", { class: "log" }, "sudo mg-install harden --confirm"),
          h("p", { class: "small" }, "If the new session cannot get in, do nothing: the change undoes itself."),
        ])));
    }
    body.push(h("details", { open: done || failed }, h("summary", {}, "The installer's output"),
      h("pre", { class: "log" }, (r.transcript || []).join("\n"))));
    if (done || failed) body.push(h("div", { class: "actions" }, h("span", { class: "spacer" }), h("button", { class: "btn", type: "button", onclick: closeWizard }, "Close the wizard")));
    const upgrading = S.mode !== "new" && S.cat.install && S.cat.install.upgrade_to;
    return screen("Step 10", done ? (upgrading ? "Upgraded" : "Installed") : failed ? (upgrading ? "The upgrade stopped" : "The install stopped") : (upgrading ? "Upgrading" : "Installing"), done ? "What to do next is in the output below: how to open the console, hand over the passkeys and back up." : `Each step shows as it runs. ${r.elapsed ? Math.floor(r.elapsed / 60) + " min " + (r.elapsed % 60) + " s so far." : ""}`, ...body);
  }

  async function poll() {
    clearTimeout(S.timer);
    try {
      const r = await api("GET", `/api/run?since=${S.next}`);
      S.next = r.next ?? S.next;
      for (const e of r.events || []) {
        if (e.event === "step-start") S.steps.push({ id: e.id, title: e.title, state: "running" });
        if (e.event === "harden-pending") S.pending = { modules: e.modules, until: e.until };
        if (e.event === "published") S.published = e.url;
        if (e.event === "step-done" || e.event === "step-failed") {
          const s = [...S.steps].reverse().find((x) => x.id === e.id && x.state === "running");
          if (s) { s.state = e.event === "step-done" ? "done" : "failed"; s.seconds = e.seconds; }
        }
      }
      S.run = r;
      if (r.secret_waiting && $("modal").hidden) showSecret();
      if (S.screen === "install") render();
      if (r.state === "running") S.timer = setTimeout(poll, 1000);
      else if (r.state === "failed") S.steps.filter((s) => s.state === "running").forEach((s) => { s.state = "failed"; });
    } catch (e) {
      S.timer = setTimeout(poll, 3000);
    }
  }

  async function keepHardening() {
    try { await api("POST", "/api/harden-confirm", {}); S.pending = null; S.keepError = ""; } catch (e) { S.keepError = e.message; }
    render();
  }

  async function showSecret() {
    const m = $("modal");
    m.hidden = false;
    let s;
    try { s = await api("POST", "/api/secret", {}); } catch (e) { m.hidden = true; return; }
    if (!s || !s.key) { m.hidden = true; return; }
    const ack = h("button", { class: "btn primary", type: "button", onclick: () => { m.replaceChildren(); m.hidden = true; } }, "The app shows a 6-digit code for Midgard");
    m.replaceChildren(h("div", { class: "modal-box", role: "dialog", "aria-modal": "true", "aria-labelledby": "secret-title" },
      h("div", { class: "eyebrow" }, "Shown once"),
      h("h2", { id: "secret-title" }, "Set up the authenticator app now"),
      h("p", { class: "small" }, `For ${s.account}. Scan the code with an authenticator app (Microsoft Authenticator, Google Authenticator or KeePassXC), or type the key in. It is not saved anywhere, and this wizard cannot show it again.`),
      s.qr ? h("img", { class: "qr", src: s.qr, alt: "QR code of the authenticator key" }) : h("p", { class: "small muted" }, "Install qrencode on the server to see a QR code here."),
      h("div", { class: "key" }, s.key),
      h("div", { class: "actions" }, h("span", { class: "spacer" }), ack)));
    ack.focus();
  }

  async function closeWizard() {
    try { await api("POST", "/api/close", {}); } catch (e) { /* already closed */ }
    try { sessionStorage.removeItem("mg-wizard"); } catch (e) { /* nothing kept */ }
    $("main").replaceChildren(screen("Midgard installer", "The wizard has closed", hosted() ? "Your server is managed from the Midgard app." : "You can close this tab and the SSH tunnel. Manage the install with mg-install status, add-user, backup and logs."));
    $("steps").replaceChildren();
  }

  // ---- start ------------------------------------------------------------------------------------------
  async function start() {
    if (!token) return fail("Open the wizard with the link the installer printed: it carries this run's key after the #.");
    $("main").replaceChildren(screen("Midgard installer", "Looking at this server…", "Its facts, the server check and the quick host checks. This takes a few seconds."));
    try {
      const r = await api("GET", "/api/run");
      S.cat = await api("GET", "/api/describe");
      if (r.state && r.state !== "none") { S.run = r; S.screen = "install"; render(); return poll(); }
    } catch (e) {
      return fail(e.message);
    }
    const first = S.cat.install?.profile || S.cat.profiles[0].id;
    S.answers = defaults(first);
    if (!S.cat.install?.status) S.answers.PROFILE = "";
    render();
  }
  start();
})();
