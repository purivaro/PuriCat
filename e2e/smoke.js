// End-to-end smoke test. Injected into the real PuriCat window by a debug build
// (see `PURICAT_E2E_SCRIPT` in src-tauri/src/lib.rs) and driven through the DOM, so every
// step goes through the real UI, the real IPC layer and real database servers.
(async () => {
  const invoke = window.__TAURI_INTERNALS__.invoke;
  const PAUSE = 1400; // long enough for the runner to take a screenshot of each stage
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const log = [];
  // Content-Security-Policy violations and uncaught errors seen while the test ran. They are
  // part of the report: under the production policy a blocked resource fails silently.
  const problems = [];
  addEventListener("securitypolicyviolation", (e) => problems.push(`csp: ${e.violatedDirective} blocked ${e.blockedURI || "inline code"} at ${e.sourceFile ?? "?"}:${e.lineNumber ?? "?"}`));
  addEventListener("error", (e) => problems.push(`error: ${e.message}`));
  addEventListener("unhandledrejection", (e) => {
    // Monaco rejects its own pending timers with "Canceled" whenever focus moves; that is not a fault.
    if (e.reason?.name !== "Canceled") problems.push(`rejection: ${e.reason?.stack ?? e.reason}`);
  });
  const report = (stage, extra) => invoke("e2e_report", { text: JSON.stringify({ stage, ...extra, problems, log }, null, 1) });
  const stage = async (name, data = {}) => {
    log.push({ stage: name, ...data });
    await report(name);
    await sleep(PAUSE);
  };

  try {
    // First load: pin language and theme, then reload so the run is deterministic.
    if (!sessionStorage.getItem("e2e")) {
      sessionStorage.setItem("e2e", "1");
      await invoke("set_setting", { key: "ui", value: JSON.stringify({ language: "en", theme: "light", aiOpen: false }) });
      location.reload();
      return;
    }
    if (window.__e2eStarted) return;
    window.__e2eStarted = true;

    const waitFor = async (fn, what, timeout = 10000) => {
      const end = Date.now() + timeout;
      for (;;) {
        const v = fn();
        if (v) return v;
        if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
        await sleep(40);
      }
    };
    const all = (sel) => [...document.querySelectorAll(sel)];
    const withText = (sel, text) => all(sel).find((e) => e.textContent.replace(/\s+/g, " ").trim().includes(text));
    const exact = (sel, text) => all(sel).find((e) => e.textContent.replace(/\s+/g, " ").trim() === text);
    const click = async (el, what) => {
      if (!el) throw new Error(`nothing to click: ${what}`);
      el.scrollIntoView({ block: "nearest" });
      el.click();
      await sleep(60);
    };
    const type = async (el, value) => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(el, value);
      el.dispatchEvent(new Event("input", { bubbles: true }));
      await sleep(30);
    };
    const field = (label) => {
      const l = all("label").find((x) => x.querySelector("span")?.textContent.trim().startsWith(label));
      if (!l) throw new Error(`no field labelled ${label}`);
      return l.querySelector("input, select");
    };
    const dialog = () => document.querySelector('[role="dialog"], [role="alertdialog"]');
    // For waiting: a field that is not there yet is not an error.
    const maybeField = (label) => {
      try {
        return field(label);
      } catch {
        return null;
      }
    };
    // A menu or popover that was closed can stay in the page, closed, when the window is
    // covered and its exit animation never runs. Only what is open counts: an item of the
    // same name in a menu that was closed earlier belongs to something else.
    const OPEN = '[data-state="open"]';
    const menuItem = (text) => all(`[role="menu"]${OPEN} [role="menuitem"]`).find((e) => e.textContent.replace(/\s+/g, " ").trim() === text);
    const menuItemWith = (text) => all(`[role="menu"]${OPEN} [role="menuitem"]`).find((e) => e.textContent.replace(/\s+/g, " ").trim().includes(text));
    // Rows are matched on their label, not on badges or engine tags around it.
    const rowLabel = (r) => r.querySelector(".truncate")?.textContent.replace(/\s+/g, " ").trim() ?? "";
    const treeRows = (text) => all("[data-tree-row]").filter((r) => rowLabel(r) === text);
    const treeRow = (text) => treeRows(text)[0];
    const rightClick = async (el) => {
      const r = el.getBoundingClientRect();
      el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: r.left + 20, clientY: r.top + 10 }));
      await sleep(150);
    };
    const key = async (k, opts = {}) => {
      (document.activeElement ?? document.body).dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, ...opts }));
      await sleep(120);
    };
    // Inactive tabs stay mounted (hidden), so always look inside the visible panel.
    const panelSel = '[role="tabpanel"]:not([hidden])';
    const gridCells = () => all(`${panelSel} [role="grid"] [role="row"]`).slice(1, 2).flatMap((r) => [...r.querySelectorAll('[role="gridcell"]')].map((c) => c.textContent.trim()));
    const footer = () => document.querySelector('[role="tabpanel"]:not([hidden]) [data-table-status]')?.textContent.replace(/\s+/g, " ").trim();
    const activePanel = () => document.querySelector('[role="tabpanel"]:not([hidden])');

    await waitFor(() => exact("h1", "Welcome to PuriCat"), "welcome tab");
    await stage("welcome-empty", { emptyState: !!withText("div", "No connections yet") });

    // ---- updates: found by the check at start-up, shown, and harmless when it cannot install
    // The runner's stand-in server announces 99.0.0, whose package does not exist.
    const updatePill = () => document.querySelector("[data-update-status]");
    const updateDialog = () => document.querySelector("[data-update-dialog]");
    await waitFor(() => updatePill()?.dataset.updateStatus === "available", "the update found at start-up");
    const updateText = updatePill().textContent.trim();
    if (updateText !== "Update available · v99.0.0") throw new Error(`the status bar says “${updateText}”`);
    if (updateDialog()) throw new Error("the check at start-up opened a dialog by itself");
    await click(updatePill(), "the update in the status bar");
    await waitFor(() => updateDialog()?.dataset.updateDialog === "available", "the update dialog");
    const updateOffered = updateDialog().textContent.replace(/\s+/g, " ").trim();
    for (const text of ["PuriCat 99.0.0 is available", "You have version ", "Released December 1, 2026.", "A release that exists only in the test.", "Check when PuriCat starts"]) {
      if (!updateOffered.includes(text)) throw new Error(`the update dialog lacks “${text}”: ${updateOffered}`);
    }
    // The switch for the check at start-up is on until the user turns it off, and is remembered.
    const autoSwitch = () => updateDialog().querySelector('[role="switch"]');
    const savedAuto = async () => JSON.parse((await invoke("get_settings")).ui).autoUpdate;
    if (autoSwitch().getAttribute("aria-checked") !== "true") throw new Error("the check at start-up is not on by default");
    await click(autoSwitch(), "turn the check at start-up off");
    await sleep(150);
    const autoOff = await savedAuto();
    await click(autoSwitch(), "and on again");
    await sleep(150);
    const autoOn = await savedAuto();
    if (autoOff !== false || autoOn !== true) throw new Error(`the switch saved ${autoOff}, then ${autoOn}`);
    await stage("update-available", { updateText, updateOffered, autoOff, autoOn });
    // Installing cannot work here (a development build is no app bundle; a bundle finds no
    // package on the stand-in server). It must say so and leave the update on offer.
    await click(updateDialog().querySelector("[data-update-install]"), "download and install");
    await waitFor(() => updateDialog()?.dataset.updateDialog === "failed", "the refusal to install", 30000);
    const updateRefused = updateDialog().querySelector("[data-update-error]").textContent.trim();
    if (!/does not run from an app bundle|The download failed/.test(updateRefused)) throw new Error(`installing failed with “${updateRefused}”`);
    if (!updateDialog().textContent.includes("The update was not installed")) throw new Error("the failure has the wrong title");
    await stage("update-refused", { updateRefused });
    await click(exact("[data-update-dialog] button", "Close"), "close the update dialog");
    await waitFor(() => !updateDialog(), "the update dialog to close");
    if (updatePill().textContent.trim() !== updateText) throw new Error(`after the failure the status bar says “${updatePill().textContent.trim()}”`);

    // ---- create connections through the dialog --------------------------------------
    const create = async ({ name, engine, host, port, user, environment }) => {
      await click(document.querySelector('button[aria-label="New connection"]'), "new connection");
      await waitFor(dialog, "connection dialog");
      if (engine) await click(withText('[role="dialog"] [role="radio"]', engine), engine);
      await type(field("Name"), name);
      await type(field("Host"), host);
      if (port) await type(field("Port"), port);
      await type(field("Username"), user);
      if (environment) await click(exact('[role="dialog"] [role="radio"]', environment), environment);
      await click(exact('[role="dialog"] button', "Test connection"), "test");
      const result = await waitFor(
        () => document.querySelector('[role="dialog"] [data-test-result]'),
        `test result for ${name}`,
        20000,
      );
      return result.textContent.replace(/\s+/g, " ").trim();
    };
    const save = async () => {
      await click(exact('[role="dialog"] button', "Create connection"), "create");
      await waitFor(() => !dialog(), "dialog to close");
    };

    const mysqlTest = await create({ name: "Demo MySQL", host: "127.0.0.1", user: "__MYSQL_USER__" });
    if (!mysqlTest.startsWith("Connected to MySQL")) throw new Error(`MySQL test failed: ${mysqlTest}`);
    await stage("dialog-mysql-tested", { message: mysqlTest });
    await save();

    const pgTest = await create({ name: "Demo PostgreSQL", engine: "PostgreSQL", host: "127.0.0.1", user: "__PG_USER__", environment: "Staging" });
    if (!pgTest.startsWith("Connected to PostgreSQL")) throw new Error(`PostgreSQL test failed: ${pgTest}`);
    log.push({ stage: "dialog-pg-tested", message: pgTest, portFollowedEngine: field("Port").value });
    await save();

    // A server that is not there must produce a clear error, not a hang or a fake success.
    const broken = await create({ name: "Unreachable", host: "127.0.0.1", port: "1", user: "nobody", environment: "Production" });
    if (broken.startsWith("Connected")) throw new Error("unreachable server reported success");
    await stage("dialog-error", { message: broken, prodWarning: !!withText('[role="dialog"] div', "consider enabling the read-only session") });
    await click(exact('[role="dialog"] button', "Cancel"), "cancel");
    await waitFor(() => !dialog(), "dialog to close");

    // ---- browse MySQL ---------------------------------------------------------------
    await click(treeRow("Demo MySQL"), "mysql node");
    await click(await waitFor(() => treeRow("puricat_e2e"), "mysql database list"), "mysql db");
    await click(await waitFor(() => treeRow("orders"), "mysql tables"), "orders");
    await waitFor(() => gridCells().includes("SO-10001"), "mysql rows");
    const mysqlFirst = gridCells();
    await stage("mysql-orders", {
      firstRow: mysqlFirst,
      footer: footer(),
      renderedRows: all(`${panelSel} [role="grid"] [role="row"]`).length - 1,
      treeGroups: all("[data-tree-row]").map(rowLabel).filter((x) => /^(Tables|Views) \(/.test(x)),
    });

    // sort descending by total_amount (two header clicks), then page forward
    const header = () => all(`${panelSel} [role="columnheader"] button`).find((b) => b.textContent.trim() === "total_amount");
    await click(header(), "sort asc");
    await waitFor(() => header().parentElement.getAttribute("aria-sort") === "ascending" && gridCells()[0] !== mysqlFirst[0], "ascending sort");
    const ascFirst = gridCells();
    await click(header(), "sort desc");
    await waitFor(() => header().parentElement.getAttribute("aria-sort") === "descending" && gridCells()[5] !== ascFirst[5], "descending sort");
    const descFirst = gridCells();
    await click(document.querySelector('[role="tabpanel"]:not([hidden]) button[aria-label="Next page"]'), "next page");
    await waitFor(() => footer()?.includes("Rows 201–400"), "second page");
    await stage("mysql-sorted-page2", { ascTotal: ascFirst[5], descTotal: descFirst[5], footer: footer() });

    await click(exact('[role="tabpanel"]:not([hidden]) [role="radio"]', "Structure"), "structure");
    await waitFor(() => activePanel().querySelector("table"), "structure table");
    await stage("mysql-structure", {
      columns: [...activePanel().querySelectorAll("tbody tr")].map((tr) => [...tr.children].slice(1).map((td) => td.textContent.trim()).join(" | ")),
    });
    // What else the structure view shows: the server's facts, the foreign key to customers,
    // the view that reads orders, the definition; a click opens the view in its own tab.
    const infoSection = (id) => activePanel()?.querySelector(`[data-info-section="${id}"]`);
    const infoText = (id) => infoSection(id)?.textContent.replace(/\s+/g, " ").trim() ?? "";
    await waitFor(() => infoSection("used-by") && activePanel().querySelector("[data-info-definition]"), "the table's information", 15000);
    const tableInfo = {
      facts: infoText("facts"),
      references: infoText("references"),
      referencedBy: infoText("referenced-by"),
      usedBy: infoText("used-by"),
      triggers: infoText("triggers"),
      definition: activePanel().querySelector("[data-info-definition]").textContent.slice(0, 40),
    };
    if (!tableInfo.facts.includes("InnoDB")) throw new Error(`facts: ${tableInfo.facts}`);
    if (!tableInfo.references.includes("customers") || !tableInfo.references.includes("fk_orders_customer")) throw new Error(`foreign keys: ${tableInfo.references}`);
    if (!tableInfo.usedBy.includes("order_totals")) throw new Error(`used by: ${tableInfo.usedBy}`);
    if (!tableInfo.definition.startsWith("CREATE TABLE `orders`")) throw new Error(`definition: ${tableInfo.definition}`);
    // The screenshot shows the sections, scrolled to them.
    infoSection("facts").scrollIntoView({ block: "start" });
    await stage("table-info", tableInfo);
    await click(infoSection("used-by").querySelector('[data-info-open="order_totals"]'), "open order_totals from the information");
    const tabInFront = () => document.querySelector('[role="tablist"] [role="tab"][aria-selected="true"]');
    await waitFor(() => tabInFront()?.title.startsWith("order_totals"), "the view in its own tab");
    log.push({ stage: "table-info-opened", tab: tabInFront().title });
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the view's tab");
    await waitFor(() => tabInFront()?.title.startsWith("orders") && infoSection("facts"), "back on orders' structure");

    // Routines and triggers: listed under the database, their text read in a dialog.
    const routineGroup = (id) => document.querySelector(`[data-routine-group="${id}"]`);
    const routineRows = (id) => [...(routineGroup(id)?.querySelectorAll("[data-tree-row]") ?? [])].slice(1);
    const routineDialog = () => document.querySelector("[data-routine-dialog]");
    await waitFor(() => routineGroup("routines") && routineGroup("triggers"), "the routines of the MySQL database", 15000);
    const routineGroups = ["routines", "triggers"].map((id) => rowLabel(routineGroup(id).querySelector("[data-tree-row]")));
    await click(routineGroup("routines").querySelector("[data-tree-row]"), "open Routines");
    await waitFor(() => routineRows("routines").length === 2, "the function and the procedure");
    const routineNames = routineRows("routines").map(rowLabel);
    await click(routineRows("routines").find((r) => rowLabel(r).startsWith("recent_orders")), "the procedure");
    const procedureText = await waitFor(() => routineDialog()?.querySelector("[data-routine-definition]")?.textContent, "the procedure's text", 15000);
    if (!procedureText.includes("PROCEDURE `recent_orders`") || !procedureText.includes("LIMIT how_many")) throw new Error(`the procedure: ${procedureText}`);
    const procedureTitle = routineDialog().querySelector("h2").textContent.trim();
    await stage("routines", { routineGroups, routineNames, procedureTitle, procedureText: procedureText.slice(0, 120) });
    await click(exact("[data-routine-dialog] button", "Close"), "close the procedure");
    await waitFor(() => !routineDialog(), "the procedure's dialog closed");
    await click(routineGroup("triggers").querySelector("[data-tree-row]"), "open Triggers");
    await waitFor(() => routineRows("triggers").length === 1, "the trigger");
    const triggerRow = rowLabel(routineRows("triggers")[0]);
    await click(routineRows("triggers")[0], "the trigger");
    const triggerText = await waitFor(() => routineDialog()?.querySelector("[data-routine-definition]")?.textContent, "the trigger's text", 15000);
    if (!triggerText.includes("audit_log_trim") || !triggerText.includes("TRIM(NEW.message)")) throw new Error(`the trigger: ${triggerText}`);
    await click(exact("[data-routine-dialog] button", "Close"), "close the trigger");
    await waitFor(() => !routineDialog(), "the trigger's dialog closed");
    // Folded again, so the tree is as the later stages expect it.
    await click(routineGroup("routines").querySelector("[data-tree-row]"), "fold Routines");
    await click(routineGroup("triggers").querySelector("[data-tree-row]"), "fold Triggers");
    log.push({ stage: "routines-trigger", triggerRow, triggerText: triggerText.slice(0, 120) });

    await click(exact('[role="tabpanel"]:not([hidden]) [role="radio"]', "Data"), "data");

    // ---- browse PostgreSQL at the same time -----------------------------------------
    await click(treeRow("Demo PostgreSQL"), "pg node");
    const pgDb = await waitFor(() => treeRows("puricat_e2e")[1], "pg database list");
    await click(pgDb, "pg db");
    await click(await waitFor(() => treeRow("shop"), "pg schemas"), "shop schema");
    const pgOrders = await waitFor(() => treeRows("orders")[1], "pg tables");
    await click(pgOrders, "pg orders");
    await waitFor(() => activePanel()?.textContent.includes("shop") && gridCells().includes("SO-10001") && gridCells().some((c) => c.includes("channel")), "pg rows");
    await stage("pg-orders", {
      firstRow: gridCells(),
      footer: footer(),
      tabs: all('[role="tab"]').map((t) => t.textContent.replace(/\s+/g, " ").trim()),
      status: document.querySelector("footer")?.textContent.trim(),
    });

    // ---- connection groups and colours -------------------------------------------------
    // A group from a connection's menu; another connection joins it; fold, rename, colour;
    // the connection dialog shows both; ungroup. Neither closes an open session.
    const groupHeader = (name) => document.querySelector(`[data-connection-group="${name}"] [data-tree-row]`);
    // The connections of a group, by their own rows (an open connection's databases are rows too).
    const inGroup = (name) =>
      [...(document.querySelector(`[data-connection-group="${name}"] [data-group-members]`)?.children ?? [])].map((member) => rowLabel(member.querySelector("[data-tree-row]")));
    const fromMenu = async (row, item, sub, what) => {
      await rightClick(row);
      await click(await waitFor(() => menuItem(item), `${item} of ${what}`), item);
      await click(await waitFor(() => menuItem(sub), `${sub} in ${item}`), sub);
    };
    const groupDialog = () => document.querySelector("[data-group-dialog]");
    await fromMenu(treeRow("Demo MySQL"), "Group", "New group…", "Demo MySQL");
    const groupTitle = (await waitFor(() => groupDialog()?.querySelector("h2")?.textContent, "the new group dialog")).trim();
    await type(groupDialog().querySelector("input"), "  Shop   demos ");
    await click(exact("[data-group-dialog] button", "Create group"), "create the group");
    await waitFor(() => !groupDialog(), "the group dialog to close");
    await waitFor(() => inGroup("Shop demos").join() === "Demo MySQL", "Demo MySQL in the group");
    await fromMenu(treeRow("Demo PostgreSQL"), "Group", "Shop demos", "Demo PostgreSQL");
    await waitFor(() => inGroup("Shop demos").includes("Demo PostgreSQL"), "Demo PostgreSQL in the group");
    // Still connected: the database list under PostgreSQL stayed, and so did its rows.
    if (!treeRows("puricat_e2e").length || !gridCells().includes("SO-10001")) throw new Error("moving a connection into a group closed its session");
    const groupCount = groupHeader("Shop demos").textContent.replace(/\s+/g, " ").trim();
    await click(groupHeader("Shop demos"), "fold the group");
    await waitFor(() => !treeRow("Demo MySQL") && !treeRow("Demo PostgreSQL"), "the group folded");
    await click(groupHeader("Shop demos"), "unfold the group");
    await waitFor(() => treeRow("Demo MySQL") && treeRow("Demo PostgreSQL"), "the group unfolded");
    await rightClick(groupHeader("Shop demos"));
    await click(await waitFor(() => menuItem("Rename group…"), "Rename group…"), "rename the group");
    await waitFor(() => groupDialog()?.querySelector("input")?.value === "Shop demos", "the group's name in the rename dialog");
    await type(groupDialog().querySelector("input"), "Demos");
    await click(exact("[data-group-dialog] button", "Rename"), "rename");
    await waitFor(() => !groupDialog() && inGroup("Demos").length === 2 && !groupHeader("Shop demos"), "the group renamed");
    await fromMenu(treeRow("Demo PostgreSQL"), "Color", "Teal", "Demo PostgreSQL");
    await waitFor(() => treeRow("Demo PostgreSQL")?.querySelector('[data-connection-color="teal"]'), "teal beside Demo PostgreSQL");
    // The colour follows the connection: its tab and the title bar's chip for the tab in front.
    const teal = await waitFor(() => {
      const tabs = all('[role="tab"]').filter((t) => t.querySelector('[data-connection-color="teal"]')).length;
      const title = document.querySelector('[data-tauri-drag-region] [data-connection-color="teal"]') ? 1 : 0;
      return tabs > 0 && { tabs, title };
    }, "teal on the PostgreSQL tab");
    await stage("connection-groups", { groupTitle, groupCount, members: inGroup("Demos"), teal });
    // The connection dialog shows both, as saved.
    await rightClick(treeRow("Demo PostgreSQL"));
    await click(await waitFor(() => menuItem("Edit…"), "Edit… of Demo PostgreSQL"), "edit Demo PostgreSQL");
    const groupField = await waitFor(() => document.querySelector("[data-connection-group-field]"), "the group field");
    const chosenColor = document.querySelector('[data-connection-color-field] [aria-checked="true"]')?.getAttribute("aria-label");
    if (groupField.value !== "Demos" || chosenColor !== "Teal") throw new Error(`the dialog shows group ${groupField.value} and colour ${chosenColor}`);
    await click(exact('[role="dialog"] button', "Cancel"), "cancel the connection dialog");
    await waitFor(() => !document.querySelector("[data-connection-group-field]"), "the connection dialog closed");
    // Ungroup: both back at the top level; the colour stays.
    await rightClick(groupHeader("Demos"));
    await click(await waitFor(() => menuItem("Ungroup"), "Ungroup"), "ungroup");
    await waitFor(() => !document.querySelector("[data-connection-group]") && treeRow("Demo MySQL") && treeRow("Demo PostgreSQL"), "the group gone");
    log.push({ stage: "connection-groups-ungrouped", color: !!treeRow("Demo PostgreSQL").querySelector('[data-connection-color="teal"]') });

    // ---- a new database from the connection's menu ------------------------------------
    // The form only chooses; the statement shown is the backend's, and it is what runs.
    const ddl = () => document.querySelector("[data-new-database]");
    const ddlButton = (label) => all("[data-new-database] button").find((b) => b.textContent.trim() === label);
    const ddlPlan = () => ddl()?.querySelector("[data-ddl-preview]")?.textContent.trim();
    const setChoice = async (select, value) => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(select, value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await sleep(60);
    };
    const newDatabase = async (connectionName) => {
      await rightClick(treeRow(connectionName));
      await click(await waitFor(() => menuItem("New database…"), `new database item of ${connectionName}`), "new database");
      await waitFor(ddl, "new database dialog");
    };

    await newDatabase("Demo MySQL");
    const ddlEmpty = {
      hint: ddl().querySelector("[data-ddl-preview-empty]")?.textContent.trim(),
      createDisabled: ddlButton("Create database").disabled,
      defaults: await waitFor(() => /\(utf8/.test(field("Character set").selectedOptions[0].textContent) && [field("Character set"), field("Collation")].map((el) => el.selectedOptions[0].textContent), "server defaults"),
    };
    await type(field("Name"), "puricat_e2e_made");
    await waitFor(() => ddlPlan() === "CREATE DATABASE `puricat_e2e_made`", "plain statement");
    await setChoice(field("Character set"), "utf8mb4");
    const collationsOffered = [...field("Collation").options].map((o) => o.value);
    if (!collationsOffered.includes("utf8mb4_bin") || collationsOffered.some((c) => c && !c.startsWith("utf8mb4"))) {
      throw new Error(`collations offered for utf8mb4: ${collationsOffered.slice(0, 8)}`);
    }
    await setChoice(field("Collation"), "utf8mb4_bin");
    const mysqlPlan = await waitFor(() => ddlPlan()?.endsWith("COLLATE utf8mb4_bin") && ddlPlan(), "statement with a collation");
    await stage("new-database", { ddlEmpty, mysqlPlan });
    await click(ddlButton("Create database"), "create database");
    await waitFor(() => !ddl(), "dialog to close after creating", 15000);
    await waitFor(() => treeRows("puricat_e2e_made").length === 1, "the new database in the explorer");

    // the same name again: the server's own refusal, shown in the dialog, which stays open
    await newDatabase("Demo MySQL");
    await type(field("Name"), "puricat_e2e_made");
    await waitFor(() => ddlPlan() === "CREATE DATABASE `puricat_e2e_made`", "statement again");
    await click(ddlButton("Create database"), "create again");
    const ddlRefused = (await waitFor(() => ddl()?.querySelector("[data-ddl-error]"), "the server's refusal")).textContent.trim();
    await click(ddlButton("Cancel"), "cancel new database");
    await waitFor(() => !ddl(), "dialog closed");

    // PostgreSQL has other choices: owner, template, encoding
    await newDatabase("Demo PostgreSQL");
    const pgChoices = {
      owner: field("Owner").selectedOptions[0].textContent,
      templates: [...field("Template").options].map((o) => o.textContent),
      encodings: [...field("Encoding").options].map((o) => o.value).filter((v) => ["UTF8", "LATIN1", "SJIS"].includes(v)),
    };
    await type(field("Name"), "puricat_e2e_made");
    await setChoice(field("Template"), "template0");
    await setChoice(field("Encoding"), "UTF8");
    const pgPlan = await waitFor(() => ddlPlan()?.endsWith("ENCODING 'UTF8'") && ddlPlan(), "postgres statement");
    await click(ddlButton("Create database"), "create postgres database");
    await waitFor(() => !ddl(), "dialog to close after creating", 15000);
    await waitFor(() => treeRows("puricat_e2e_made").length === 2, "the new database under both servers");
    log.push({ stage: "new-database-made", ddlRefused, pgChoices, pgPlan });

    // ---- the database menu: edit, open a SQL file, flush, rename, drop ------------------
    const dbDialog = (kind) => document.querySelector(kind ? `[data-database-dialog="${kind}"]` : "[data-database-dialog]");
    const dbButton = (label) => all("[data-database-dialog] button").find((b) => b.textContent.trim() === label);
    const dbPlan = () => dbDialog()?.querySelector("[data-ddl-preview]")?.textContent.trim();
    // The same database name exists under both servers: take the row below its connection.
    const dbRowOf = (connectionName, database) => {
      const rows = all("[data-tree-row]");
      return rows.slice(rows.indexOf(treeRow(connectionName)) + 1).find((r) => rowLabel(r) === database);
    };
    const dbMenu = async (connectionName, database, item) => {
      await rightClick(dbRowOf(connectionName, database));
      await click(await waitFor(() => menuItem(item), `${item} of ${database}`), item);
    };

    // MySQL: the form opens on what the server has, and sends only what was changed
    await rightClick(dbRowOf("Demo MySQL", "puricat_e2e_made"));
    const dbMenuItems = (await waitFor(() => menuItem("Edit database…") && all(`[role="menu"]${OPEN} [role="menuitem"]`), "database menu")).map((e) => e.textContent.replace(/\s+/g, " ").trim());
    await click(menuItem("Edit database…"), "edit database");
    await waitFor(() => dbDialog("edit") && maybeField("Collation")?.value === "utf8mb4_bin", "the database as it is now");
    const editBefore = {
      charset: field("Character set").value,
      saveDisabled: dbButton("Save changes").disabled,
      empty: dbDialog().querySelector("[data-ddl-preview-empty]")?.textContent.trim(),
    };
    await setChoice(field("Collation"), "utf8mb4_unicode_ci");
    const editPlan = await waitFor(() => dbPlan()?.includes("COLLATE") && dbPlan(), "alter statement");
    if (editPlan !== "ALTER DATABASE `puricat_e2e_made` COLLATE utf8mb4_unicode_ci;") throw new Error(`alter statement: ${editPlan}`);
    await stage("database-edit", { dbMenuItems, editBefore, editPlan });
    await click(dbButton("Save changes"), "save database");
    await waitFor(() => !dbDialog(), "edit dialog to close", 15000);

    // a SQL file opens in a query tab on that database; nothing runs
    await dbMenu("Demo MySQL", "puricat_e2e_made", "Open SQL file…");
    const openedFile = await waitFor(() => document.querySelector(`${panelSel} [data-sql-tab]`)?.__editor?.getValue(), "the file in a query tab", 30000);
    if (openedFile !== "SELECT 42 AS answer; -- เปิดจากไฟล์\n") throw new Error(`opened file: ${JSON.stringify(openedFile)}`);
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the file's tab");

    // MySQL maintenance from the connection's menu: the statement is shown, then run
    await rightClick(treeRow("Demo MySQL"));
    await click(await waitFor(() => menuItem("Flush"), "flush submenu"), "flush");
    await click(await waitFor(() => menuItem("Status"), "flush status"), "flush status");
    const flushPlan = await waitFor(() => dbDialog("flush") && dbPlan(), "flush statement");
    if (flushPlan !== "FLUSH STATUS") throw new Error(`flush statement: ${flushPlan}`);
    await click(dbButton("Run"), "run flush");
    await waitFor(() => !dbDialog(), "flush dialog to close", 15000);
    const flushToast = (await waitFor(() => withText("[data-sonner-toast]", "FLUSH STATUS"), "flush toast")).textContent.replace(/\s+/g, " ").trim();

    // PostgreSQL: the encoding read back from the server, then a new name
    await dbMenu("Demo PostgreSQL", "puricat_e2e_made", "Edit database…");
    await waitFor(() => dbDialog("edit") && maybeField("Encoding")?.value === "UTF8", "the postgres database as it is now");
    await type(field("Name"), "puricat_e2e_renamed");
    const renamePlan = await waitFor(() => dbPlan()?.includes("RENAME TO") && dbPlan(), "rename statement");
    if (renamePlan !== 'ALTER DATABASE "puricat_e2e_made" RENAME TO "puricat_e2e_renamed";') throw new Error(`rename statement: ${renamePlan}`);
    await click(dbButton("Save changes"), "rename database");
    await waitFor(() => !dbDialog(), "rename dialog to close", 15000);
    await waitFor(() => dbRowOf("Demo PostgreSQL", "puricat_e2e_renamed") && treeRows("puricat_e2e_made").length === 1, "the new name in the explorer");

    // drop: only after the name was typed exactly
    await dbMenu("Demo PostgreSQL", "puricat_e2e_renamed", "Drop database…");
    const dropPlan = await waitFor(() => dbDialog("drop") && dbPlan(), "drop statement");
    if (dropPlan !== 'DROP DATABASE "puricat_e2e_renamed"') throw new Error(`drop statement: ${dropPlan}`);
    const dropHolds = await waitFor(() => dbDialog().querySelector("[data-drop-contents]")?.textContent.trim(), "what the database holds");
    const dropName = dbDialog().querySelector("input");
    const dropStates = [dbButton("Drop database").disabled];
    await type(dropName, "puricat_e2e_rename");
    dropStates.push(dbButton("Drop database").disabled);
    await type(dropName, "puricat_e2e_renamed");
    await waitFor(() => !dbButton("Drop database").disabled, "drop button once the name is typed");
    if (dropStates.some((disabled) => !disabled)) throw new Error("the drop button was enabled before the name was typed");
    await stage("database-drop", { dropPlan, dropHolds });
    await click(dbButton("Drop database"), "drop database");
    await waitFor(() => !dbDialog(), "drop dialog to close", 15000);
    await waitFor(() => !dbRowOf("Demo PostgreSQL", "puricat_e2e_renamed"), "the database gone from the explorer");
    log.push({ stage: "database-menu", flushPlan, flushToast, renamePlan });

    // ---- the table menu: definition, rename, empty, drop --------------------------------
    const tableDialog = (kind) => document.querySelector(kind ? `[data-table-dialog="${kind}"]` : "[data-table-dialog]");
    const tableButton = (label) => all("[data-table-dialog] button").find((b) => b.textContent.trim() === label);
    const tablePlan = () => tableDialog()?.querySelector("[data-ddl-preview]")?.textContent.trim();
    const tableMenu = async (connectionName, name, item) => {
      await rightClick(await waitFor(() => dbRowOf(connectionName, name), `${name} in the explorer`));
      await click(await waitFor(() => menuItem(item), `${item} of ${name}`), item);
    };
    // A table of the test's own, made behind the UI's back and found by refreshing.
    const scratchId = (await invoke("list_connections")).find((c) => c.engine === "mysql").id;
    const scratchSql = async (sql) => {
      const outcome = await invoke("run_sql", { id: scratchId, tab: "e2e-scratch", database: "puricat_e2e", sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab: "e2e-scratch" });
      const failed = outcome.statements.find((s) => s.status !== "ok");
      if (failed) throw new Error(`scratch statement ${failed.status}: ${JSON.stringify(failed).slice(0, 300)}`);
      return outcome;
    };
    // ---- a page that is slow to come: Stop ends its read on the server --------------------
    // A view whose rows after the 150th each wait 30 s: a page of 100 comes at once, one of
    // 200 (the default) or the second page of 100 does not.
    await scratchSql(
      "CREATE VIEW e2e_slow AS WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 300) SELECT n, IF(n > 150, SLEEP(30), 0) AS waited FROM c",
    );
    await dbMenu("Demo MySQL", "puricat_e2e", "Refresh");
    // The Views group is closed: opened for this stage, and closed again after it.
    const mysqlViews = () => {
      const rows = all("[data-tree-row]");
      return rows.slice(rows.indexOf(treeRow("Demo MySQL")) + 1).find((r) => rowLabel(r).startsWith("Views ("));
    };
    await click(await waitFor(mysqlViews, "MySQL's views group"), "open the views group");
    await click(await waitFor(() => dbRowOf("Demo MySQL", "e2e_slow"), "the slow view in the explorer"), "open the slow view");
    const loadStop = () => document.querySelector(`${panelSel} [data-load-stop]`);
    const loadStopped = () => document.querySelector(`${panelSel} [data-load-stopped]`);
    const stoppedText = () => loadStopped()?.parentElement.textContent.replace(/\s+/g, " ").trim();
    // Whether the server still runs a read of the view, a moment after Stop.
    const stillReading = async () => {
      let n = -1;
      for (let i = 0; i < 30 && n !== 0; i++) {
        if (i > 0) await sleep(100);
        n = Number((await scratchSql("SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE ID <> CONNECTION_ID() AND INFO LIKE '%e2e_slow%'")).statements[0].results[0].rows[0][0]);
      }
      return n;
    };
    // The first page: Stop beside "Loading…", then what happened and what can be done
    await click(await waitFor(loadStop, "Stop beside the first page's Loading…", 10000), "stop the first page");
    await waitFor(loadStopped, "the stopped state", 10000);
    const firstStop = { text: stoppedText(), running: await stillReading() };
    if (!firstStop.text.startsWith("Loading stopped") || !firstStop.text.includes("Try again") || firstStop.running !== 0) {
      throw new Error(`the first page stopped: ${JSON.stringify(firstStop)}`);
    }
    await stage("table-load-stopped", firstStop);
    // A page on screen while the next one is slow: Stop in the status bar
    const pageSize = document.querySelector(`${panelSel} select[aria-label="Rows per page"]`);
    Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(pageSize, "100");
    pageSize.dispatchEvent(new Event("change", { bubbles: true }));
    await waitFor(() => !loadStopped() && footer()?.includes("Rows 1–100"), "the first 100 rows, at once", 15000);
    await click(document.querySelector(`${panelSel} button[aria-label="Next page"]`), "the next page, which is slow");
    const slowFooter = await waitFor(() => loadStop() && footer(), "Stop in the status bar", 10000);
    await stage("table-load-slow", { slowFooter });
    await click(loadStop(), "stop the next page");
    await waitFor(loadStopped, "stopped again", 10000);
    const nextStop = { slowFooter, running: await stillReading() };
    if (!/^Loading the rows…\s*Stop$/.test(slowFooter) || nextStop.running !== 0) throw new Error(`the next page stopped: ${JSON.stringify(nextStop)}`);
    log.push({ stage: "table-load-stop-next", ...nextStop });
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the slow view's tab");
    await scratchSql("DROP VIEW e2e_slow");
    await click(mysqlViews(), "close the views group again");
    await waitFor(() => mysqlViews().getAttribute("aria-expanded") === "false", "the views group closed");

    await scratchSql("CREATE TABLE e2e_scratch (id INT PRIMARY KEY AUTO_INCREMENT, note VARCHAR(40) NOT NULL); INSERT INTO e2e_scratch (note) VALUES ('หนึ่ง'), ('two')");
    await dbMenu("Demo MySQL", "puricat_e2e", "Refresh");

    // Definition: MySQL's own statement, which opens in a query tab without running
    await rightClick(await waitFor(() => dbRowOf("Demo MySQL", "e2e_scratch"), "the scratch table in the explorer"));
    const tableMenuItems = (await waitFor(() => menuItem("Definition…") && all(`[role="menu"]${OPEN} [role="menuitem"]`), "table menu")).map((e) => e.textContent.replace(/\s+/g, " ").trim());
    await click(menuItem("Definition…"), "definition");
    const definition = await waitFor(() => tableDialog("definition")?.querySelector("[data-definition]")?.textContent, "the table's definition", 15000);
    if (!definition.startsWith("CREATE TABLE `e2e_scratch` (")) throw new Error(`definition: ${definition}`);
    const definitionSource = tableDialog().querySelector("[data-definition-source]").textContent.trim();
    await stage("table-definition", { tableMenuItems, definition, definitionSource });
    await click(tableButton("Open in query tab"), "open the definition in a query tab");
    await waitFor(() => !tableDialog(), "definition dialog to close");
    const definitionTab = await waitFor(() => document.querySelector(`${panelSel} [data-sql-tab]`)?.__editor?.getValue(), "the definition in a query tab", 30000);
    if (definitionTab !== definition) throw new Error(`the query tab holds ${JSON.stringify(definitionTab)}`);
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the definition's tab");

    // PostgreSQL has no such statement: the text is put together from the catalogue, and says so
    await tableMenu("Demo PostgreSQL", "orders", "Definition…");
    const pgDefinition = await waitFor(() => tableDialog("definition")?.querySelector("[data-definition]")?.textContent, "the postgres definition", 15000);
    if (!pgDefinition.startsWith('CREATE TABLE "shop"."orders" (') || !/CONSTRAINT \S+ PRIMARY KEY \(id\)/.test(pgDefinition)) throw new Error(`postgres definition: ${pgDefinition}`);
    const pgDefinitionSource = tableDialog().querySelector("[data-definition-source]").textContent.trim();
    if (!pgDefinitionSource.includes("pg_dump")) throw new Error(`postgres definition note: ${pgDefinitionSource}`);
    await click(tableButton("Close"), "close the definition");
    await waitFor(() => !tableDialog(), "definition dialog to close");

    // Export as SQL: the definition and the rows in one file, which makes the same table in
    // another database when it is opened and run there
    await tableMenu("Demo MySQL", "e2e_scratch", "Export as SQL…");
    await waitFor(() => tableDialog("dump") && all('[data-dump-option] [role="switch"]').length === 2, "the export form");
    const dumpOptions = all("[data-dump-option]").map((o) => `${o.dataset.dumpOption}:${o.querySelector('[role="switch"]').getAttribute("aria-checked")}`);
    if (dumpOptions.join() !== "structure:true,data:true") throw new Error(`export options: ${dumpOptions}`);
    await click(tableButton("Export…"), "export as SQL");
    const dumpDone = await waitFor(() => tableDialog("dump")?.querySelector("[data-dump-done]")?.textContent.trim(), "the export written", 20000);
    if (dumpDone !== "2 rows written to __WORK__/dump.sql") throw new Error(`export: ${dumpDone}`);
    await stage("table-dump", { dumpOptions, dumpDone });
    await click(tableButton("Close"), "close the export");
    await waitFor(() => !tableDialog(), "export dialog to close");
    await dbMenu("Demo MySQL", "puricat_e2e_made", "Open SQL file…");
    const dumpFile = await waitFor(() => document.querySelector(`${panelSel} [data-sql-tab]`)?.__editor?.getValue(), "the export in a query tab", 30000);
    if (!dumpFile.includes("CREATE TABLE `e2e_scratch` (") || !dumpFile.includes("INSERT INTO `e2e_scratch` (`id`, `note`) VALUES\n  (1, 'หนึ่ง'),\n  (2, 'two');")) {
      throw new Error(`the exported file: ${dumpFile}`);
    }
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the export's tab");
    const madeSql = async (sql) => {
      const outcome = await invoke("run_sql", { id: scratchId, tab: "e2e-made", database: "puricat_e2e_made", sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab: "e2e-made" });
      const failed = outcome.statements.find((s) => s.status !== "ok");
      if (failed) throw new Error(`statement in puricat_e2e_made ${failed.status}: ${JSON.stringify(failed).slice(0, 300)}`);
      return outcome;
    };
    await madeSql(dumpFile);
    const dumpLoaded = (await madeSql("SELECT id, note FROM e2e_scratch ORDER BY id")).statements[0].results[0].rows.map((r) => r.join(" "));
    if (dumpLoaded.join() !== "1 หนึ่ง,2 two") throw new Error(`the export loaded as ${dumpLoaded}`);
    await madeSql("DROP TABLE e2e_scratch");
    log.push({ stage: "table-dump-loaded", dumpLoaded });

    // Copy table to…: the same table made in another database of the server, its rows with
    // it; what will run there is shown first, and the table's own database is not offered
    await tableMenu("Demo MySQL", "e2e_scratch", "Copy table to…");
    const copyForm = () => tableDialog("copyTable");
    const intoSelect = await waitFor(
      () => copyForm()?.querySelector('[data-table-copy-database] option[value="puricat_e2e_made"]') && copyForm().querySelector("[data-table-copy-database]"),
      "the databases to copy into",
      20000,
    );
    const copyOffered = [...intoSelect.options].map((o) => o.value).filter(Boolean);
    if (copyOffered.includes("puricat_e2e")) throw new Error(`the table's own database was offered: ${copyOffered}`);
    await setChoice(intoSelect, "puricat_e2e_made");
    const copyPlan = await waitFor(() => copyForm()?.querySelector("[data-table-copy-plan]")?.textContent, "what the copy will run", 20000);
    if (!copyPlan.startsWith("CREATE TABLE `e2e_scratch` (") || !copyPlan.includes("-- then its rows")) throw new Error(`the copy's plan: ${copyPlan}`);
    await stage("table-copy-plan", { copyOffered, copyPlan: copyPlan.slice(0, 160) });
    await click(tableButton("Copy table"), "copy the table");
    const copyDone = await waitFor(() => copyForm()?.querySelector("[data-table-copy-done]")?.textContent.trim(), "the table copied", 30000);
    if (copyDone !== "“e2e_scratch” is in puricat_e2e_made with 2 rows.") throw new Error(`the copy: ${copyDone}`);
    if (copyForm().querySelector("[data-table-copy-unapplied]")) throw new Error("a statement after the rows was refused");
    const copiedRows = (await madeSql("SELECT id, note FROM e2e_scratch ORDER BY id")).statements[0].results[0].rows.map((r) => r.join(" "));
    if (copiedRows.join() !== "1 หนึ่ง,2 two") throw new Error(`the copied rows: ${copiedRows}`);
    await stage("table-copy", { copyDone, copiedRows });
    await click(tableButton("Close"), "close the copy");
    await waitFor(() => !tableDialog(), "copy dialog to close");
    // The copy goes again, so that the later stages find one e2e_scratch in the explorer.
    await madeSql("DROP TABLE e2e_scratch");
    await dbMenu("Demo MySQL", "puricat_e2e_made", "Refresh");
    await waitFor(() => treeRows("e2e_scratch").length === 1, "one e2e_scratch in the explorer again", 15000);

    // Copy tables to…: every table of the database made again in another one, with its rows
    // (views left out, and said so); all made first, then the rows, then the foreign keys
    await dbMenu("Demo MySQL", "puricat_e2e", "Copy tables to…");
    const dbCopy = () => document.querySelector("[data-database-copy]");
    const dbCopyInto = await waitFor(
      () => dbCopy()?.querySelector('[data-database-copy-database] option[value="puricat_e2e_made"]') && dbCopy().querySelector("[data-database-copy-database]"),
      "the databases to copy the tables into",
      20000,
    );
    await setChoice(dbCopyInto, "puricat_e2e_made");
    const dbCopyTables = (await waitFor(() => dbCopy()?.querySelectorAll("[data-database-copy-table]").length && all("[data-database-copy-table]"), "the tables to copy", 30000)).map(
      (li) => li.dataset.databaseCopyTable,
    );
    const dbCopyLeftOut = dbCopy().querySelector("[data-database-copy-left-out]")?.textContent.trim() ?? "";
    if (!["customers", "orders", "e2e_scratch"].every((n) => dbCopyTables.includes(n)) || !dbCopyLeftOut.includes("order_totals")) {
      throw new Error(`the tables to copy: ${dbCopyTables} / ${dbCopyLeftOut}`);
    }
    await stage("database-copy-plan", { dbCopyTables, dbCopyLeftOut });
    await click(exact("[data-database-copy] button", "Copy tables"), "copy the tables");
    const dbCopyDone = await waitFor(() => dbCopy()?.querySelector("[data-database-copy-done]")?.textContent.trim(), "the tables copied", 120000);
    if (!dbCopyDone.startsWith(`${dbCopyTables.length} tables are in puricat_e2e_made, with `)) throw new Error(`the copy of the tables: ${dbCopyDone}`);
    if (dbCopy().querySelector("[data-database-copy-unapplied]")) throw new Error("a statement after the rows was refused");
    const countIn = async (run) => Number((await run("SELECT COUNT(*) FROM orders")).statements[0].results[0].rows[0][0]);
    const dbCopyOrders = [await countIn(scratchSql), await countIn(madeSql)];
    if (dbCopyOrders[0] !== dbCopyOrders[1] || dbCopyOrders[0] === 0) throw new Error(`orders here and there: ${dbCopyOrders}`);
    await stage("database-copy", { dbCopyDone, dbCopyOrders });
    await click(exact("[data-database-copy] button", "Close"), "close the copy of the tables");
    await waitFor(() => !dbCopy(), "the copy of the tables closed");
    // The copies go again, so that the later stages find each table once in the explorer.
    await madeSql(`SET FOREIGN_KEY_CHECKS = 0; DROP TABLE ${dbCopyTables.map((n) => "`" + n + "`").join(", ")}; SET FOREIGN_KEY_CHECKS = 1`);
    await dbMenu("Demo MySQL", "puricat_e2e_made", "Refresh");
    await waitFor(() => treeRows("e2e_scratch").length === 1, "each table once in the explorer again", 15000);

    // Rename: nothing to run until the name differs, then the exact statement
    await tableMenu("Demo MySQL", "e2e_scratch", "Rename…");
    await waitFor(() => tableDialog("rename") && field("New name").value === "e2e_scratch", "the rename form");
    const renameBefore = { disabled: tableButton("Rename").disabled, empty: tableDialog().querySelector("[data-ddl-preview-empty]")?.textContent.trim() };
    if (!renameBefore.disabled) throw new Error("rename was enabled with the old name");
    await type(field("New name"), "e2e_scratch2");
    const tableRenamePlan = await waitFor(tablePlan, "rename statement");
    if (tableRenamePlan !== "RENAME TABLE `puricat_e2e`.`e2e_scratch` TO `puricat_e2e`.`e2e_scratch2`") throw new Error(`rename statement: ${tableRenamePlan}`);
    await waitFor(() => !tableButton("Rename").disabled, "rename button");
    await click(tableButton("Rename"), "rename table");
    await waitFor(() => !tableDialog(), "rename dialog to close", 15000);
    await waitFor(() => dbRowOf("Demo MySQL", "e2e_scratch2") && !dbRowOf("Demo MySQL", "e2e_scratch"), "the new name in the explorer");

    // Empty: only after the name was typed; the table's open tab then shows no rows
    await click(dbRowOf("Demo MySQL", "e2e_scratch2"), "open the scratch table");
    await waitFor(() => gridCells().includes("หนึ่ง"), "the scratch table's rows");
    await tableMenu("Demo MySQL", "e2e_scratch2", "Empty table…");
    const emptyPlan = await waitFor(() => tableDialog("empty") && tablePlan(), "empty statement");
    if (emptyPlan !== "TRUNCATE TABLE `puricat_e2e`.`e2e_scratch2`") throw new Error(`empty statement: ${emptyPlan}`);
    const confirmName = () => tableDialog().querySelector("input");
    const emptyStates = [tableButton("Empty table").disabled];
    await type(confirmName(), "e2e_scratch");
    emptyStates.push(tableButton("Empty table").disabled);
    await type(confirmName(), "e2e_scratch2");
    await waitFor(() => !tableButton("Empty table").disabled, "empty button once the name is typed");
    if (emptyStates.some((disabled) => !disabled)) throw new Error("the empty button was enabled before the name was typed");
    await click(tableButton("Empty table"), "empty table");
    await waitFor(() => !tableDialog(), "empty dialog to close", 15000);
    await waitFor(() => !activePanel().textContent.includes("หนึ่ง"), "the open tab to read the emptied table again");
    const leftRows = Number((await scratchSql("SELECT COUNT(*) FROM e2e_scratch2")).statements[0].results[0].rows[0][0]);
    if (leftRows !== 0) throw new Error(`${leftRows} rows left after emptying`);

    // Drop: the table goes from the explorer and its tab closes
    await tableMenu("Demo MySQL", "e2e_scratch2", "Drop table…");
    const tableDropPlan = await waitFor(() => tableDialog("drop") && tablePlan(), "drop table statement");
    if (tableDropPlan !== "DROP TABLE `puricat_e2e`.`e2e_scratch2`") throw new Error(`drop table statement: ${tableDropPlan}`);
    const tableDropContents = await waitFor(() => /closed/.test(tableDialog().querySelector("[data-table-contents]")?.textContent) && tableDialog().querySelector("[data-table-contents]").textContent.trim(), "what dropping takes with it");
    const tableDropDisabled = tableButton("Drop table").disabled;
    await type(confirmName(), "e2e_scratch2");
    await waitFor(() => !tableButton("Drop table").disabled, "drop table button once the name is typed");
    if (!tableDropDisabled) throw new Error("the drop table button was enabled before the name was typed");
    await stage("table-drop", { tableDropPlan, tableDropContents });
    await click(tableButton("Drop table"), "drop table");
    await waitFor(() => !tableDialog(), "drop table dialog to close", 15000);
    await waitFor(() => !dbRowOf("Demo MySQL", "e2e_scratch2") && !all('[role="tab"]').some((x) => x.title.startsWith("e2e_scratch2")), "the table gone from the explorer and its tab closed");
    log.push({ stage: "table-menu", pgDefinition, pgDefinitionSource, renameBefore, tableRenamePlan, emptyPlan });

    // ---- views through a form: a new view, tried and created; its query changed; dropped --
    const viewDialog = (kind) => document.querySelector(kind ? `[data-view-dialog="${kind}"]` : "[data-view-dialog]");
    const viewButton = (label) => all("[data-view-dialog] button").find((b) => b.textContent.replace(/\s+/g, " ").trim().startsWith(label));
    const viewPlan = () => viewDialog()?.querySelector("[data-ddl-preview]")?.textContent.trim();
    const viewEditor = () => viewDialog()?.querySelector("form")?.__editor;
    const scratchCount = async (sql) => Number((await scratchSql(sql)).statements[0].results[0].rows[0][0]);

    // New view…: the form holds the SELECT only; the statement around it is the backend's
    await dbMenu("Demo MySQL", "puricat_e2e", "New view…");
    await waitFor(() => viewDialog("new") && viewEditor(), "the view form with its editor", 30000);
    const viewBefore = {
      title: viewDialog().querySelector("h2")?.textContent.trim(),
      createDisabled: viewButton("Create view").disabled,
      empty: viewDialog().querySelector("[data-ddl-preview-empty]")?.textContent.trim(),
    };
    if (!viewBefore.createDisabled) throw new Error("create view was enabled with nothing typed");
    await type(field("Name"), "e2e_view");
    const viewQuery = "SELECT id, order_no, total_amount FROM orders WHERE status = 'Cancelled' AND id <= 40";
    viewEditor().setValue(viewQuery);
    const viewCreatePlan = await waitFor(() => viewPlan()?.includes("Cancelled") && viewPlan(), "create view statement");
    if (viewCreatePlan !== `CREATE VIEW \`puricat_e2e\`.\`e2e_view\` AS\n${viewQuery};`) throw new Error(`create view statement: ${viewCreatePlan}`);

    // a statement that is not one reading query is refused before anything exists
    viewEditor().setValue(`${viewQuery}; DROP TABLE orders`);
    const viewRefusal = await waitFor(() => !viewPlan() && viewDialog().querySelector("[data-ddl-preview-empty] .text-danger")?.textContent.trim(), "the refusal of two statements");
    if (!viewButton("Create view").disabled) throw new Error("create view was enabled for two statements");
    viewEditor().setValue(viewQuery);
    await waitFor(() => viewPlan() === viewCreatePlan && !viewButton("Create view").disabled, "the statement again");

    // Preview rows: read-only, and what it shows is what the server counts
    const cancelled = await scratchCount("SELECT COUNT(*) FROM orders WHERE status = 'Cancelled' AND id <= 40");
    if (!(cancelled > 1 && cancelled < 100)) throw new Error(`the fixture gives ${cancelled} rows for the view's query`);
    await click(viewButton("Preview rows"), "preview rows");
    const viewRows = () => all("[data-view-dialog] [data-view-rows] tbody tr");
    await waitFor(() => viewRows().length > 0, "the previewed rows", 20000);
    const viewTried = {
      rows: viewRows().length,
      columns: all("[data-view-dialog] [data-view-rows] th").map((th) => th.textContent.trim()),
      first: [...viewRows()[0].querySelectorAll("td")].map((td) => td.textContent.trim()),
      summary: viewDialog().querySelector("[data-view-tried]").textContent.trim(),
    };
    if (viewTried.rows !== cancelled || viewTried.columns.join() !== "id,order_no,total_amount" || !viewTried.summary.startsWith(`${cancelled} rows · `)) {
      throw new Error(`preview: ${JSON.stringify(viewTried)}, the server counts ${cancelled}`);
    }
    await stage("view-new", { viewBefore, viewCreatePlan, viewRefusal, viewTried });
    await click(viewButton("Create view"), "create view");
    await waitFor(() => !viewDialog(), "view form to close", 15000);
    await waitFor(() => dbRowOf("Demo MySQL", "e2e_view"), "the new view in the explorer, under Views");
    if ((await scratchCount("SELECT COUNT(*) FROM e2e_view")) !== cancelled) throw new Error("the created view does not give the previewed rows");

    // Edit view…: MySQL gives back its own rewriting of the query; another query replaces it
    await rightClick(dbRowOf("Demo MySQL", "e2e_view"));
    const viewMenuItems = (await waitFor(() => menuItem("Edit view…") && all(`[role="menu"]${OPEN} [role="menuitem"]`), "view menu")).map((e) => e.textContent.replace(/\s+/g, " ").trim());
    await click(menuItem("Edit view…"), "edit view");
    const viewKept = await waitFor(() => viewDialog("edit") && viewEditor()?.getValue(), "the view's query as the server keeps it", 30000);
    if (!/^select /i.test(viewKept) || !viewKept.includes("`puricat_e2e`.`orders`") || !field("Name").disabled) throw new Error(`edit view opened with ${viewKept}`);
    const viewQuery2 = "SELECT id, order_no, total_amount, status FROM orders WHERE status = 'Completed' AND id <= 40";
    viewEditor().setValue(viewQuery2);
    const viewReplacePlan = await waitFor(() => viewPlan()?.includes("Completed") && viewPlan(), "replace view statement");
    if (viewReplacePlan !== `CREATE OR REPLACE VIEW \`puricat_e2e\`.\`e2e_view\` AS\n${viewQuery2};`) throw new Error(`replace view statement: ${viewReplacePlan}`);
    await waitFor(() => !viewButton("Save view").disabled, "save view button");
    await click(viewButton("Save view"), "save view");
    await waitFor(() => !viewDialog(), "view form to close after saving", 15000);
    const completed = await scratchCount("SELECT COUNT(*) FROM orders WHERE status = 'Completed' AND id <= 40");
    const viewAfter = {
      rows: await scratchCount("SELECT COUNT(*) FROM e2e_view"),
      columns: await scratchCount("SELECT COUNT(*) FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = 'puricat_e2e' AND TABLE_NAME = 'e2e_view'"),
    };
    if (viewAfter.rows !== completed || viewAfter.columns !== 4) throw new Error(`after the edit the view gives ${JSON.stringify(viewAfter)}, expected ${completed} rows and 4 columns`);

    // ...and it goes the way any view goes: the Drop view… form
    await tableMenu("Demo MySQL", "e2e_view", "Drop view…");
    const viewDropPlan = await waitFor(() => tableDialog("drop") && tablePlan(), "drop view statement");
    if (viewDropPlan !== "DROP VIEW `puricat_e2e`.`e2e_view`") throw new Error(`drop view statement: ${viewDropPlan}`);
    await type(confirmName(), "e2e_view");
    await waitFor(() => !tableButton("Drop view").disabled, "drop view button once the name is typed");
    await click(tableButton("Drop view"), "drop view");
    await waitFor(() => !tableDialog(), "drop view dialog to close", 15000);
    await waitFor(() => !dbRowOf("Demo MySQL", "e2e_view"), "the view gone from the explorer");
    // The form opened "Views" to show the new view; the stages that follow find it closed, as it was.
    const viewsGroup = () => all("[data-tree-row]").find((r) => rowLabel(r).startsWith("Views ("));
    const viewsWereOpened = viewsGroup().getAttribute("aria-expanded") === "true";
    if (!viewsWereOpened) throw new Error("creating a view did not open the Views group");
    await click(viewsGroup(), "close the views group again");
    await waitFor(() => viewsGroup().getAttribute("aria-expanded") === "false", "the views group closed");
    log.push({ stage: "view-form", viewMenuItems, viewKept, viewReplacePlan, viewAfter });

    // ---- users and privileges: the accounts, a new user from a template, its grants, drop
    const usersDialog = () => document.querySelector("[data-users-dialog]");
    const usersView = (kind) => usersDialog()?.querySelector(`[data-users-view="${kind}"]`);
    const usersButton = (label) => all("[data-users-dialog] button").find((b) => b.textContent.trim() === label);
    const accountRow = (label) => all("[data-users-dialog] [data-account-row]").find((r) => r.dataset.accountRow === label);
    // The statements of a form, once they answer the choices on screen.
    const usersPlan = () => all("[data-users-dialog] [data-ddl-preview]:not([aria-busy='true']) pre").map((p) => p.textContent.trim());
    const badges = (row) => [...row.querySelectorAll("span")].filter((x) => x.children.length === 0).map((x) => x.textContent.trim());
    await rightClick(treeRow("Demo MySQL"));
    await click(await waitFor(() => menuItem("Users and privileges…"), "users menu item"), "users and privileges");
    await waitFor(() => usersView("browse") && accountRow("mysql.sys@localhost"), "the accounts of the server");
    // this connection's own account is marked, and so are the server's own
    const ownRow = all("[data-users-dialog] [data-account-row]").find((r) => badges(r).includes("you"));
    if (!ownRow || !ownRow.dataset.accountRow.startsWith("__MYSQL_USER__@")) throw new Error(`the account marked "you": ${ownRow?.dataset.accountRow}`);
    if (!badges(accountRow("mysql.sys@localhost")).includes("server's own")) throw new Error("mysql.sys is not marked as the server's own");
    // its grants as the server prints them; the forms are not offered for it
    await click(ownRow, "own account");
    const ownGrants = await waitFor(() => usersDialog().querySelector("[data-grants]")?.textContent, "grants of the own account");
    if (!ownGrants.startsWith("GRANT ")) throw new Error(`grants of the own account: ${ownGrants.slice(0, 80)}`);
    const ownFixed = [usersButton("Change password…").disabled, usersButton("Drop user…").disabled];
    if (ownFixed.some((disabled) => !disabled)) throw new Error("the own account can be changed from the list");
    await stage("users", { ownAccount: ownRow.dataset.accountRow, accounts: all("[data-users-dialog] [data-account-row]").length, ownGrants: ownGrants.slice(0, 120) });

    // a read-only user for one database: the statements with the password masked
    await click(usersButton("New user…"), "new user");
    await waitFor(() => usersView("new"), "new user form");
    const userNoPlan = usersDialog().querySelector("[data-ddl-preview-empty]")?.textContent.trim();
    await click(usersDialog().querySelector('[data-template="readOnly"]'), "read-only template");
    await type(field("User name"), "puricat_e2e_user");
    await setChoice(field("May connect from"), "localhost");
    await waitFor(() => [...field("Database").options].some((o) => o.value === "puricat_e2e"), "databases to choose from");
    // Only the count goes into the report: the other databases on a developer's server are theirs.
    const userDatabases = [...field("Database").options].map((o) => o.value).filter(Boolean);
    const systemOffered = userDatabases.filter((d) => ["mysql", "information_schema", "performance_schema", "sys"].includes(d));
    if (systemOffered.length > 0) throw new Error(`system databases are offered: ${systemOffered}`);
    await setChoice(field("Database"), "puricat_e2e");
    const userMasked = "CREATE USER 'puricat_e2e_user'@'localhost' IDENTIFIED BY '••••••••';\nGRANT SELECT, SHOW VIEW ON `puricat\\_e2e`.* TO 'puricat_e2e_user'@'localhost';";
    const userPlan = await waitFor(() => usersPlan().length === 1 && usersPlan()[0], "statements of the new user");
    if (userPlan !== userMasked) throw new Error(`statements of the new user: ${userPlan}`);
    // nothing is created without a password
    if (!usersButton("Create user").disabled) throw new Error("a user can be created without a password");
    // a generated password is shown, and then the statement holds it, as it will be written
    await click(usersButton("Generate"), "generate a password");
    const generated = field("Password").value;
    if (!/^[A-Za-z0-9]{24}$/.test(generated) || field("Password").type !== "text") throw new Error("the generated password is not 24 letters and digits in view");
    await waitFor(() => usersPlan()[0] === userMasked.replace("'••••••••'", `'${generated}'`), "the statement with the password");
    // hidden again, the mask is back
    await click(usersDialog().querySelector('button[aria-label="Hide the password"]'), "hide the password");
    await waitFor(() => usersPlan()[0] === userMasked && field("Password").type === "password", "the mask again");
    await waitFor(() => !usersButton("Create user").disabled, "create button");
    await stage("user-new", { userNoPlan, databasesOffered: userDatabases.length, userPlan });
    await click(usersButton("Create user"), "create user");
    // the one chance to copy the password, then the new account in the list, selected
    const kept = (await waitFor(() => usersDialog().querySelector("[data-users-done] [data-password]"), "the password to copy", 15000)).value;
    if (kept !== generated) throw new Error("the password shown after creating is not the one that was set");
    // shown this once: Escape must not throw it away; only "Done" leaves it. (Cancelable, as a
    // real key press is: the dialog keeps its screen by cancelling the key.)
    await key("Escape", { cancelable: true });
    if (!usersDialog()?.querySelector("[data-users-done] [data-password]")) throw new Error("Escape threw away the password shown once");
    await click(usersButton("Done"), "done");
    await waitFor(() => usersView("browse") && accountRow("puricat_e2e_user@localhost")?.getAttribute("aria-selected") === "true", "the new account, selected");
    const userGrants = await waitFor(() => {
      const text = usersDialog().querySelector("[data-grants]")?.textContent;
      return text?.includes("puricat_e2e_user") && text;
    }, "grants of the new user");
    if (!userGrants.includes("GRANT SELECT, SHOW VIEW ON `puricat\\_e2e`.*")) throw new Error(`grants of the new user: ${userGrants}`);
    // the server has it so: reading that database, and nothing more in it
    const granted = await scratchCount("SELECT COUNT(*) FROM mysql.db WHERE User = 'puricat_e2e_user' AND Host = 'localhost' AND Db = 'puricat\\\\_e2e' AND Select_priv = 'Y' AND Show_view_priv = 'Y' AND Insert_priv = 'N' AND Delete_priv = 'N'");
    if (granted !== 1) throw new Error("the server does not hold the grant the form showed");

    // drop: only after the account was typed as it is written, host included
    await click(usersButton("Drop user…"), "drop user");
    const userDropPlan = await waitFor(() => usersView("drop") && usersDialog().querySelector("[data-ddl-preview]")?.textContent.trim(), "drop user statement");
    if (userDropPlan !== "DROP USER 'puricat_e2e_user'@'localhost';") throw new Error(`drop user statement: ${userDropPlan}`);
    const userConfirm = usersDialog().querySelector("[data-confirm-name]");
    const userDropStates = [usersButton("Drop user").disabled];
    await type(userConfirm, "puricat_e2e_user");
    userDropStates.push(usersButton("Drop user").disabled);
    await type(userConfirm, "puricat_e2e_user@localhost");
    await waitFor(() => !usersButton("Drop user").disabled, "drop user button once the account is typed");
    if (userDropStates.some((disabled) => !disabled)) throw new Error("the drop user button was enabled before the account was typed");
    await click(usersButton("Drop user"), "drop the user");
    await waitFor(() => usersView("browse") && !accountRow("puricat_e2e_user@localhost"), "the account gone from the list", 15000);
    if ((await scratchCount("SELECT COUNT(*) FROM mysql.user WHERE User = 'puricat_e2e_user'")) !== 0) throw new Error("the dropped user is still on the server");
    await click(usersDialog().querySelector('button[aria-label="Close"]'), "close users and privileges");
    await waitFor(() => !usersDialog(), "users dialog closed");
    log.push({ stage: "users-form", userGrants, userDropPlan });

    // ---- backups: a database's menu, a folder of the user's choice, the history, a schedule
    const backupDialog = () => document.querySelector("[data-backup-dialog]");
    const inBackup = (sel) => backupDialog()?.querySelector(sel);
    const backUp = async (connectionName, extension) => {
      await dbMenu(connectionName, "puricat_e2e", "Back up…");
      await waitFor(() => inBackup("[data-backup-tool]"), `the dump tool for ${connectionName}`, 20000);
      const tool = inBackup("[data-backup-tool]").textContent.replace(/\s+/g, " ").trim();
      // Nothing was chosen yet: the folder offered is in the user's Documents. It is only
      // created when a backup is made, and the test chooses another one first.
      const offered = inBackup("[data-backup-folder]").textContent.trim();
      if (!offered.endsWith("/Documents/PuriCat Backups")) throw new Error(`the folder offered is ${offered}`);
      await click(inBackup("[data-backup-choose]"), "choose the folder");
      await waitFor(() => inBackup("[data-backup-folder]").textContent.trim() === "__WORK__/backups", "the chosen folder");
      const preview = inBackup("[data-backup-file-name]").textContent.trim();
      const pattern = new RegExp(`^${connectionName.replace(" ", "-")}_puricat_e2e_\\d{4}-\\d\\d-\\d\\d_\\d{6}\\.${extension.replace(".", "\\.")}$`);
      if (!pattern.test(preview)) throw new Error(`the file name previewed is ${preview}`);
      if (all("[data-backup-run]").length !== 0) throw new Error("a database that was never backed up has a history");
      await click(inBackup("[data-backup-now]"), "back up now");
      const result = await waitFor(() => inBackup("[data-backup-result]"), "the backup to end", 60000);
      const said = result.textContent.replace(/\s+/g, " ").trim();
      if (result.dataset.backupResult !== "ok" || !said.includes("Backup saved")) throw new Error(`the backup of ${connectionName} ended with: ${said}`);
      const file = said.match(/\/[^ ]+_puricat_e2e_[\d_-]+\.[a-z.]+/)?.[0];
      if (!file?.startsWith("__WORK__/backups/") || !file.endsWith(`.${extension}`)) throw new Error(`the backup was saved as ${file}`);
      await waitFor(() => all("[data-backup-run]").length === 1 && inBackup('[data-backup-run="ok"]'), "the run in the history");
      return { tool, preview, file, history: inBackup("[data-backup-run]").textContent.replace(/\s+/g, " ").trim() };
    };
    const closeBackup = async () => {
      await click(inBackup('button[aria-label="Close"]'), "close the backup dialog");
      await waitFor(() => !backupDialog(), "the backup dialog to close");
    };

    // ---- restore: a backup of the history, into a database that is made for it
    const restoreDialog = () => document.querySelector("[data-restore-dialog]");
    const inRestore = (sel) => restoreDialog()?.querySelector(sel);
    const ordersIn = async (connectionName, database, schema) => {
      const id = (await invoke("list_connections")).find((c) => c.name === connectionName).id;
      return (await invoke("count_rows", { id, table: { database, schema, name: "orders" }, filters: [], job: crypto.randomUUID() })).count;
    };
    const restoreInto = async (connectionName, schema, loader, shot) => {
      await click(inBackup("[data-backup-restore]"), "restore…");
      const nameField = await waitFor(() => inRestore("[data-restore-name]"), "the restore dialog");
      // The name offered says where the data came from and when; it is never the source's own.
      const offered = nameField.value;
      if (!/^puricat_e2e_restored_\d{8}_\d{4}$/.test(offered)) throw new Error(`the name offered for the restored database is ${offered}`);
      // A database that exists is refused before anything runs: nothing is ever replaced.
      await type(nameField, "puricat_e2e");
      const refusal = await waitFor(() => {
        const said = inRestore("[data-restore-no-plan]")?.textContent ?? "";
        return said.includes("already exists") && said;
      }, "the refusal of a name that is taken", 20000);
      if (!inRestore("[data-restore-run]").disabled) throw new Error("Restore was enabled for a database that exists");
      await type(nameField, "puricat_e2e_restored");
      const plan = await waitFor(() => {
        const shown = inRestore("[data-restore-plan]");
        return shown?.getAttribute("aria-busy") === "false" && shown.textContent.includes("puricat_e2e_restored") && shown.textContent.replace(/\s+/g, " ").trim();
      }, "the plan of the restore", 20000);
      if (!plan.includes("CREATE DATABASE") || !plan.includes(`Then ${loader} `)) throw new Error(`the restore plan of ${connectionName} is: ${plan}`);
      if (shot) await stage("restore-plan", { offered, refusal, plan });
      await click(inRestore("[data-restore-run]"), "restore");
      const result = await waitFor(() => inRestore("[data-restore-result]"), "the restore to end", 60000);
      const said = result.textContent.replace(/\s+/g, " ").trim();
      if (result.dataset.restoreResult !== "ok" || !said.includes("Restored into “puricat_e2e_restored”")) throw new Error(`the restore on ${connectionName} ended with: ${said}`);
      // The new database is in the explorer, and holds as many orders as the source has now.
      await waitFor(() => dbRowOf(connectionName, "puricat_e2e_restored"), "the restored database in the explorer", 15000);
      const orders = [await ordersIn(connectionName, "puricat_e2e", schema), await ordersIn(connectionName, "puricat_e2e_restored", schema)];
      if (orders[0] !== 1250 || orders[1] !== orders[0]) throw new Error(`the restored database of ${connectionName} holds ${orders[1]} orders, the source ${orders[0]}`);
      if (shot) await stage("restore-done", { said });
      await click(inRestore("[data-restore-close]"), "close the restore dialog");
      await waitFor(() => !restoreDialog(), "the restore dialog to close");
      return { offered, refusal, plan, said, orders: orders[1] };
    };

    // ---- restore over a database that exists: the one the restore above made, changed first
    const restoreOver = async (connectionName, schema, backupFirst, shot) => {
      const id = (await invoke("list_connections")).find((c) => c.name === connectionName).id;
      const orders = schema ? `${schema}.orders` : "orders";
      await invoke("run_sql", { id, tab: "e2e-restore-over", database: "puricat_e2e_restored", sql: `DELETE FROM ${orders} WHERE id > 1000`, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab: "e2e-restore-over" });
      if ((await ordersIn(connectionName, "puricat_e2e_restored", schema)) !== 1000) throw new Error("the rows to bring back were not deleted");
      await click(inBackup("[data-backup-restore]"), "restore…");
      await waitFor(() => inRestore("[data-restore-name]"), "the restore dialog");
      await click(exact('[data-restore-dialog] [role="radio"]', "A database that exists"), "over a database that exists");
      const target = await waitFor(() => {
        const select = inRestore("[data-restore-target]");
        return select && !select.disabled && select.options.length > 1 && select;
      }, "the databases to restore over", 20000);
      // Nothing is chosen for the person, and nothing runs until a name is typed.
      if (target.value !== "") throw new Error(`the restore over a database offered ${target.value}`);
      if (!inRestore("[data-restore-run]").disabled) throw new Error("Replace was enabled with no database chosen");
      // Only whether they are there: the list holds every database on the test's server.
      const own = [...target.options].map((o) => o.value).filter((v) => /^(mysql|sys|information_schema|performance_schema|postgres|template[01])$/.test(v));
      if (own.length) throw new Error(`the server's own databases were offered: ${own}`);
      const offered = target.options.length - 1;
      await setChoice(target, "puricat_e2e_restored");
      const typed = await waitFor(() => inRestore("[data-restore-typed]"), "the field to type the name", 20000);
      const box = inRestore("[data-restore-backup-first]");
      if (!box.checked) throw new Error("the backup first was not offered ticked");
      if (!backupFirst) {
        await click(box, "no backup first");
        await waitFor(() => !inRestore("[data-restore-plan-backup]"), "the plan without the backup");
      }
      const plan = inRestore("[data-restore-plan]").textContent.replace(/\s+/g, " ").trim();
      if (backupFirst !== plan.includes("backs up “puricat_e2e_restored” first") || !plan.includes("loads the backup into “puricat_e2e_restored”") || !plan.includes("holds"))
        throw new Error(`the plan of the restore over a database on ${connectionName} is: ${plan}`);
      await type(typed, "puricat_e2e_restore");
      await sleep(100);
      if (!inRestore("[data-restore-run]").disabled) throw new Error("Replace was enabled with the name mistyped");
      await type(typed, "puricat_e2e_restored");
      await waitFor(() => !inRestore("[data-restore-run]").disabled, "Replace enabled once the name is typed");
      if (shot) await stage("restore-over-plan", { offered, plan });
      await click(inRestore("[data-restore-run]"), "restore over the database");
      const result = await waitFor(() => inRestore("[data-restore-result]"), "the restore over the database to end", 60000);
      const said = result.textContent.replace(/\s+/g, " ").trim();
      if (result.dataset.restoreResult !== "ok" || !said.includes("Restored over “puricat_e2e_restored”") || backupFirst !== said.includes("was backed up to"))
        throw new Error(`the restore over a database on ${connectionName} ended with: ${said}`);
      const back = await ordersIn(connectionName, "puricat_e2e_restored", schema);
      if (back !== 1250) throw new Error(`after the restore over it, ${connectionName}'s database holds ${back} orders`);
      const runs = await invoke("list_backup_runs", { id, database: "puricat_e2e_restored", limit: 5 });
      if (runs.length !== (backupFirst ? 1 : 0) || (backupFirst && (runs[0].status !== "ok" || runs[0].scheduled || !runs[0].file.startsWith("__WORK__/backups/"))))
        throw new Error(`the backups of the database restored over: ${JSON.stringify(runs)}`);
      if (shot) await stage("restore-over-done", { said });
      await click(inRestore("[data-restore-close]"), "close the restore dialog");
      await waitFor(() => !restoreDialog(), "the restore dialog to close");
      return { plan, said, orders: back, backup: runs[0]?.file ?? null };
    };

    const mysqlBackup = await backUp("Demo MySQL", "sql.gz");
    await stage("backup-done", { mysqlBackup });
    const mysqlRestore = await restoreInto("Demo MySQL", null, "mysql", true);
    const mysqlOver = await restoreOver("Demo MySQL", null, true, true);
    // A schedule: every day at 03:15, keeping three. A development build installs no
    // background runner, and the dialog says that the schedule will not run instead of
    // showing a next time.
    await click(exact('[data-backup-dialog] [role="radio"]', "Every day"), "every day");
    await type(await waitFor(() => inBackup("[data-backup-time]"), "the time field"), "03:15");
    await type(inBackup("[data-backup-keep]"), "3");
    const scheduleStatus = () => inBackup("[data-backup-schedule-status]").textContent.replace(/\s+/g, " ").trim();
    await waitFor(() => scheduleStatus() === "Not saved yet.", "the schedule shown as not saved");
    await click(inBackup("[data-backup-save]"), "save the schedule");
    await waitFor(() => scheduleStatus().includes("development build does not install the background runner"), "the schedule's status", 15000);
    const backupConnection = (await invoke("list_connections")).find((c) => c.name === "Demo MySQL").id;
    const savedJob = (await invoke("backup_plan", { id: backupConnection, database: "puricat_e2e" })).job;
    if (JSON.stringify(savedJob.schedule) !== '{"kind":"daily","hour":3,"minute":15}' || savedJob.keep !== 3 || savedJob.destination !== "__WORK__/backups")
      throw new Error(`the job was saved as ${JSON.stringify(savedJob)}`);
    await stage("backup-schedule", { status: scheduleStatus(), savedJob });
    await click(exact('[data-backup-dialog] [role="radio"]', "Off"), "schedule off");
    await click(await waitFor(() => exact("[data-backup-dialog] button", "Remove schedule"), "the remove button"), "remove the schedule");
    await waitFor(() => scheduleStatus() === "Backups are made only when you ask.", "the schedule removed", 15000);
    await closeBackup();

    // PostgreSQL: its own archive by default, into the folder chosen for this database.
    const pgBackup = await backUp("Demo PostgreSQL", "dump");
    const pgRestore = await restoreInto("Demo PostgreSQL", "shop", "pg_restore", false);
    const pgOver = await restoreOver("Demo PostgreSQL", "shop", false, false);
    await closeBackup();
    // Opened again, the dialog remembers the folder and shows the run.
    await dbMenu("Demo PostgreSQL", "puricat_e2e", "Back up…");
    await waitFor(() => inBackup("[data-backup-folder]")?.textContent.trim() === "__WORK__/backups" && all("[data-backup-run]").length === 1, "the remembered folder and the history", 20000);
    await closeBackup();
    log.push({ stage: "backups", mysqlBackup, pgBackup, mysqlRestore, pgRestore, mysqlOver, pgOver });

    // ---- an encrypted backup (ADR 0052): a passphrase saved, the archive encrypted, then
    // restored over PostgreSQL's restored database with the passphrase it was made with,
    // after the saved one was changed. The runner checks the file itself after "done".
    await dbMenu("Demo PostgreSQL", "puricat_e2e", "Back up…");
    await waitFor(() => inBackup("[data-backup-folder]")?.textContent.trim() === "__WORK__/backups", "the backup dialog again", 20000);
    await click(inBackup('[data-backup-encrypt] [role="switch"]'), "encrypt the file");
    const setter = await waitFor(() => inBackup("[data-passphrase-setter]"), "the form for the backup passphrase");
    if (!inBackup("[data-backup-now]").disabled) throw new Error("Back up now was enabled with encryption on and no passphrase saved");
    const passphraseStatus = () => inBackup("[data-passphrase-status]").textContent.trim();
    const savePassphrase = () => inBackup("[data-passphrase-save]");
    await type(setter.querySelector('[data-passphrase="new"]'), "too short");
    await waitFor(() => passphraseStatus() === "At least 12 characters.", "a short passphrase refused");
    await type(inBackup('[data-passphrase="new"]'), "correct horse battery");
    await type(inBackup('[data-passphrase="again"]'), "correct horse batterY");
    await waitFor(() => passphraseStatus() === "The two passphrases are not the same.", "two passphrases that differ");
    if (!savePassphrase().disabled) throw new Error("Save passphrase was enabled with two passphrases that differ");
    await type(inBackup('[data-passphrase="again"]'), "correct horse battery");
    await waitFor(() => !savePassphrase().disabled, "Save passphrase enabled");
    const encryptedName = inBackup("[data-backup-file-name]").textContent.trim();
    if (!encryptedName.endsWith(".dump.age")) throw new Error(`the encrypted backup would be named ${encryptedName}`);
    await stage("backup-passphrase", { encryptedName });
    await click(savePassphrase(), "save the passphrase");
    await waitFor(() => inBackup("[data-backup-encrypt-on]") && !inBackup("[data-passphrase-setter]"), "the passphrase saved");
    await click(inBackup("[data-backup-now]"), "back up now, encrypted");
    const sealedResult = await waitFor(() => inBackup("[data-backup-result]"), "the encrypted backup to end", 60000);
    const sealedFile = sealedResult.querySelector(".font-mono")?.textContent.trim();
    if (sealedResult.dataset.backupResult !== "ok" || !sealedFile?.startsWith("__WORK__/backups/Demo-PostgreSQL_puricat_e2e_") || !sealedFile.endsWith(".dump.age"))
      throw new Error(`the encrypted backup ended with: ${sealedResult.textContent.replace(/\s+/g, " ").trim()}`);
    await waitFor(() => all("[data-backup-run]").length === 2 && inBackup("[data-backup-run] [data-backup-run-encrypted]"), "the encrypted run first in the history");
    await stage("backup-encrypted", { sealedFile });
    // Another passphrase from now on: the backup just made keeps the one it was made with.
    await click(inBackup("[data-backup-passphrase-change]"), "change the passphrase");
    await waitFor(() => inBackup("[data-passphrase-setter]")?.textContent.includes("Backups made before keep the passphrase they were made with."), "the form to change the passphrase");
    await type(inBackup('[data-passphrase="new"]'), "another passphrase 2026");
    await type(inBackup('[data-passphrase="again"]'), "another passphrase 2026");
    await click(await waitFor(() => !savePassphrase().disabled && savePassphrase(), "Save passphrase enabled"), "save the new passphrase");
    await waitFor(() => inBackup("[data-backup-encrypt-on]"), "the new passphrase saved");

    // The restore asks for the passphrase the file was made with, and checks it first.
    const sealedId = (await invoke("list_connections")).find((c) => c.name === "Demo PostgreSQL").id;
    await invoke("run_sql", { id: sealedId, tab: "e2e-restore-sealed", database: "puricat_e2e_restored", sql: "DELETE FROM shop.orders WHERE id > 1000", options: { maxRows: 10, changeLimit: null } });
    await invoke("close_console", { tab: "e2e-restore-sealed" });
    if ((await ordersIn("Demo PostgreSQL", "puricat_e2e_restored", "shop")) !== 1000) throw new Error("the rows to bring back were not deleted");
    await click(inBackup("[data-backup-restore]"), "restore the encrypted backup…");
    await waitFor(() => inRestore('[data-restore-passphrase="ask"]'), "the restore to ask for the passphrase", 20000);
    const gateText = () => inRestore("[data-restore-passphrase]").textContent.replace(/\s+/g, " ").trim();
    if (!gateText().includes("Encrypted with another passphrase than the one saved in the Keychain")) throw new Error(`the restore said: ${gateText()}`);
    await click(exact('[data-restore-dialog] [role="radio"]', "A database that exists"), "over a database that exists");
    await setChoice(await waitFor(() => inRestore("[data-restore-target]")?.querySelector('option[value="puricat_e2e_restored"]') && inRestore("[data-restore-target]"), "the databases to restore over", 20000), "puricat_e2e_restored");
    const sealedTyped = await waitFor(() => inRestore("[data-restore-typed]"), "the field to type the name", 20000);
    const firstBox = inRestore("[data-restore-backup-first]");
    if (firstBox.checked) await click(firstBox, "no backup first");
    await type(sealedTyped, "puricat_e2e_restored");
    await sleep(150);
    if (!inRestore("[data-restore-run]").disabled) throw new Error("Replace was enabled before the passphrase was given");
    await type(inRestore('[data-passphrase="restore"]'), "not the passphrase at all");
    await click(inRestore("[data-passphrase-check]"), "check a wrong passphrase");
    await waitFor(() => inRestore('[data-passphrase-result="wrong"]'), "a wrong passphrase refused", 20000);
    if (!inRestore("[data-restore-run]").disabled) throw new Error("Replace was enabled with a wrong passphrase");
    await type(inRestore('[data-passphrase="restore"]'), "correct horse battery");
    await click(inRestore("[data-passphrase-check]"), "check the passphrase");
    await waitFor(() => inRestore('[data-passphrase-result="opens"]'), "the passphrase to open the backup", 20000);
    await waitFor(() => !inRestore("[data-restore-run]").disabled, "Replace enabled once the passphrase opens the backup");
    const gateSaid = gateText();
    await stage("restore-passphrase", { gate: gateSaid });
    await click(inRestore("[data-restore-run]"), "restore the encrypted backup over the database");
    const sealedRestore = await waitFor(() => inRestore("[data-restore-result]"), "the encrypted restore to end", 60000);
    const sealedSaid = sealedRestore.textContent.replace(/\s+/g, " ").trim();
    if (sealedRestore.dataset.restoreResult !== "ok" || !sealedSaid.includes("Restored over “puricat_e2e_restored”")) throw new Error(`the encrypted restore ended with: ${sealedSaid}`);
    const sealedBack = await ordersIn("Demo PostgreSQL", "puricat_e2e_restored", "shop");
    if (sealedBack !== 1250) throw new Error(`after the encrypted restore the database holds ${sealedBack} orders`);
    await click(inRestore("[data-restore-close]"), "close the restore dialog");
    await waitFor(() => !restoreDialog(), "the restore dialog to close");
    await closeBackup();
    log.push({ stage: "backup-encrypted", encryptedName, sealedFile, gate: gateSaid, said: sealedSaid, orders: sealedBack });


    // ---- editing: type, paste from a spreadsheet, undo, review, save ------------------
    const gridEl = () => document.querySelector(`${panelSel} [role="grid"]`);
    const dataRows = () => all(`${panelSel} [role="grid"] [role="row"]`).slice(1);
    const cellAt = (r, c) => dataRows()[r]?.querySelectorAll('[role="gridcell"]')[c];
    const cellText = (r, c) => cellAt(r, c)?.textContent;
    const mouse = (el, type) => el.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, button: 0 }));
    const selectCell = async (r, c) => {
      mouse(cellAt(r, c), "mousedown");
      window.dispatchEvent(new MouseEvent("mouseup"));
      gridEl().focus();
      await sleep(60);
    };
    const gridKey = async (k, opts = {}) => {
      gridEl().dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...opts }));
      await sleep(120);
    };
    const editor = () => document.querySelector(`${panelSel} [aria-label="Edit cell"]`);
    const typeInEditor = async (text) => {
      const el = await waitFor(editor, "cell editor");
      const proto = el.tagName === "TEXTAREA" ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, text);
      el.dispatchEvent(new Event("input", { bubbles: true }));
      await sleep(40);
      editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      await sleep(120);
    };
    const dirtySummary = () => document.querySelector(`${panelSel} [data-dirty-summary]`)?.textContent.trim();
    const panelButton = (label) => all(`${panelSel} button`).find((b) => b.textContent.trim().startsWith(label) || b.getAttribute("aria-label") === label);
    const editState = () => document.querySelector(`${panelSel} [data-edit-state]`)?.dataset.editState;

    // ---- filter rows: the PostgreSQL orders table is still in front ----------------------
    const filterBar = () => document.querySelector(`${panelSel} [data-filter-bar]`);
    const filterRows = () => all(`${panelSel} [data-filter-row]`);
    const filterCount = () => document.querySelector(`${panelSel} [data-filter-count]`)?.textContent.trim() ?? "0";
    const columnCells = (c) => dataRows().map((r) => r.querySelectorAll('[role="gridcell"]')[c]?.textContent.trim());
    const choose = async (select, value) => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(select, value);
      select.dispatchEvent(new Event("change", { bubbles: true }));
      await sleep(60);
    };
    const condition = async (row, column, op, value) => {
      await choose(filterRows()[row].querySelectorAll("select")[0], column);
      await choose(filterRows()[row].querySelectorAll("select")[1], op);
      await type(filterRows()[row].querySelector("input"), value);
    };
    const STATUS = 4;
    const TOTAL = 5;

    // 0. The exact number of rows is counted only when asked for. Until then the footer has
    //    the server's estimate, or nothing.
    const countButton = () => document.querySelector(`${panelSel} [data-count-rows]`);
    const rowCount = () => document.querySelector(`${panelSel} [data-row-count]`)?.textContent.replace(/\s+/g, " ").trim();
    const truth = async (sql) => {
      const id = (await invoke("list_connections")).find((c) => c.engine === "postgres").id;
      const outcome = await invoke("run_sql", { id, tab: "e2e-check-count", database: "puricat_e2e", sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab: "e2e-check-count" });
      return Number(outcome.statements[0].results[0].rows[0][0]);
    };
    const counted = { before: footer(), asked: !!rowCount() };
    await click(await waitFor(countButton, "the count button"), "count rows");
    await waitFor(() => rowCount()?.includes("1,250 in total"), "the exact count");
    counted.all = footer();
    // The same rows on another page: the count stays.
    await click(document.querySelector(`${panelSel} button[aria-label="Next page"]`), "next page");
    await waitFor(() => footer()?.includes("Rows 201–400"), "second page");
    counted.onPageTwo = rowCount();
    await click(document.querySelector(`${panelSel} button[aria-label="Previous page"]`), "previous page");
    await waitFor(() => footer()?.includes("Rows 1–200"), "first page again");
    if (counted.asked || !counted.onPageTwo?.includes("1,250")) throw new Error(`the exact count is not shown when it should be: ${JSON.stringify(counted)}`);

    await click(document.querySelector(`${panelSel} [data-filter-toggle]`), "filter button");
    await waitFor(filterBar, "filter bar");
    // A new condition starts on the first column; a number is offered comparisons.
    const offered = [...filterRows()[0].querySelectorAll("select")[1].options].map((o) => o.value);

    // 1. An enum column, matched as the text the grid shows whatever the case; sent with Enter.
    await condition(0, "status", "contains", "PEND");
    filterRows()[0].querySelector("input").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await waitFor(() => footer()?.includes("1 condition applied") && columnCells(STATUS).every((v) => v === "Pending"), "one condition");
    // Other rows now: the count of the whole table is gone, and the matches can be counted.
    counted.afterFilter = rowCount() ?? null;
    const pending = await truth("SELECT count(*) FROM shop.orders WHERE status::text ILIKE '%pend%'");
    if (pending > 200) {
      await click(await waitFor(countButton, "the count button, for the matches"), "count matches");
      await waitFor(() => rowCount()?.includes("match"), "the number of matches");
      counted.matches = rowCount();
      if (!counted.matches.includes(pending.toLocaleString("en-US"))) throw new Error(`the footer says ${counted.matches}, the database ${pending}`);
    } else if (countButton()) {
      throw new Error("a count is offered although every matching row is on the page");
    }
    if (counted.afterFilter) throw new Error(`the table's count outlived the filter: ${counted.afterFilter}`);
    counted.pending = pending;
    await stage("table-count", { counted, footer: footer() });
    const oneCondition = {
      footer: footer(),
      statuses: [...new Set(columnCells(STATUS))],
      headerMarks: all(`${panelSel} [role="columnheader"]`).filter((h) => h.querySelector('[aria-label="Filtered"]')).map((h) => h.textContent.trim()),
    };

    // 2. A second condition, on a number, sent with the button. Both must hold.
    await click(panelButton("Add condition"), "add condition");
    await condition(1, "total_amount", "greaterOrEqual", "9000");
    const note = document.querySelector(`${panelSel} [data-filter-note]`).textContent.trim();
    await click(panelButton("Apply"), "apply");
    await waitFor(() => filterCount() === "2" && columnCells(TOTAL).every((v) => Number(v) >= 9000), "two conditions");
    const twoConditions = { note, footer: footer(), rows: dataRows().length, statuses: [...new Set(columnCells(STATUS))], smallest: Math.min(...columnCells(TOTAL).map(Number)) };
    if (twoConditions.rows !== 4) throw new Error(`the two conditions should leave 4 rows, not ${twoConditions.rows}`);
    await stage("table-filter", { offered, oneCondition, twoConditions });

    // 3. Nothing matches: the grid says so, and offers the way back.
    await condition(0, "order_no", "equals", "SO-NOPE");
    await click(panelButton("Apply"), "apply");
    const emptyState = await waitFor(() => document.querySelector(`${panelSel} [data-filter-empty]`), "no-match state");
    await stage("table-filter-empty", { text: emptyState.textContent.replace(/\s+/g, " ").trim(), footer: footer() });
    await click(emptyState.querySelector("button"), "clear from the empty state");
    await waitFor(() => filterCount() === "0" && dataRows().length > 20 && !footer().includes("condition"), "filter cleared");
    const barReset = filterRows().length === 1 && filterRows()[0].querySelector("input").value === "";

    // 4. A value the column's type cannot hold: the server's refusal is shown, not an empty grid.
    await condition(0, "total_amount", "equals", "abc");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => activePanel().textContent.includes("Could not load the table"), "filter error");
    const filterRefusal = all(`${panelSel} *`).find((e) => e.children.length === 0 && e.textContent.includes("invalid input syntax"))?.textContent.trim();
    if (!filterRefusal) throw new Error("the server's refusal of the filter value is not shown");
    await click(all(`${panelSel} button`).filter((b) => b.textContent.trim() === "Clear filter").pop(), "clear after the error");
    await waitFor(() => filterCount() === "0" && dataRows().length > 20, "rows after the error");

    // 5. From a cell: "Filter by this value" adds the condition and shows it in the bar.
    await selectCell(0, STATUS);
    await rightClick(cellAt(0, STATUS));
    await click(await waitFor(() => menuItem("Filter by this value"), "cell menu"), "filter by this value");
    await waitFor(() => filterCount() === "1" && new Set(columnCells(STATUS)).size === 1, "filter from a cell");
    const fromCell = {
      column: filterRows()[0].querySelectorAll("select")[0].value,
      op: filterRows()[0].querySelectorAll("select")[1].value,
      value: filterRows()[0].querySelector("input").value,
      statuses: [...new Set(columnCells(STATUS))],
      footer: footer(),
    };
    await stage("table-filter-cell", { barReset, filterRefusal, fromCell });
    await click(panelButton("Clear filter"), "clear filter");
    await waitFor(() => filterCount() === "0" && new Set(columnCells(STATUS)).size > 1, "every row again");

    // 6. Any of the conditions instead of all, a list pasted as lines, a range, a condition
    //    switched off. The numbers follow from the fixture: 16 orders of 9,000 or more
    //    (SO-10113 is one), 18 between 100 and 250 (SO-10001 is one, SO-10002 is not).
    const matchChoice = (label) => all(`${panelSel} [data-filter-match] [role="radio"]`).find((b) => b.textContent.trim() === label);
    const rowsShown = (n) => new RegExp(`Rows 1–${n}(?!\\d)`).test(footer() ?? "");
    const orderNos = () => columnCells(1);
    await choose(filterRows()[0].querySelectorAll("select")[0], "order_no");
    await choose(filterRows()[0].querySelectorAll("select")[1], "in");
    const pastedLines = new DataTransfer();
    pastedLines.setData("text/plain", "SO-10113\r\nSO-10001\r\nSO-10002\r\n");
    filterRows()[0].querySelector("input").dispatchEvent(new ClipboardEvent("paste", { clipboardData: pastedLines, bubbles: true, cancelable: true }));
    const listBox = await waitFor(() => filterRows()[0].querySelector("[data-filter-values]") && filterRows()[0].querySelector("input").value, "the pasted list in the box");
    const listHint = filterRows()[0].querySelector("[data-filter-values]").textContent.trim();
    if (listBox !== "SO-10113, SO-10001, SO-10002" || listHint !== "3 values") throw new Error(`pasted lines became “${listBox}” (${listHint})`);
    if (matchChoice("any")) throw new Error("all / any is offered with one condition");
    await click(panelButton("Add condition"), "add condition");
    await condition(1, "total_amount", "greaterOrEqual", "9000");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => filterCount() === "2" && dataRows().length === 1 && orderNos()[0] === "SO-10113", "both conditions: one order");
    const allOf = { footer: footer(), label: filterRows()[1].querySelector(":scope > span").textContent.trim() };
    await click(matchChoice("any"), "match any");
    const anyNote = document.querySelector(`${panelSel} [data-filter-note]`).textContent.trim();
    await click(panelButton("Apply"), "apply");
    await waitFor(() => rowsShown(18) && footer().includes("any of 2 conditions applied"), "either condition: 18 orders");
    const anyOf = { note: anyNote, footer: footer(), label: filterRows()[1].querySelector(":scope > span").textContent.trim() };
    const eitherTruth = await truth("SELECT count(*) FROM shop.orders WHERE order_no IN ('SO-10113', 'SO-10001', 'SO-10002') OR total_amount >= 9000");
    if (eitherTruth !== 18 || allOf.label !== "and" || anyOf.label !== "or") throw new Error(`any of the conditions: ${JSON.stringify({ eitherTruth, allOf, anyOf })}`);

    // a range, both ends included
    await choose(filterRows()[1].querySelectorAll("select")[1], "between");
    await type(filterRows()[1].querySelectorAll("input")[0], "100");
    await type(filterRows()[1].querySelectorAll("input")[1], "250");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => rowsShown(20), "the list or the range: 20 orders");
    const rangeTruth = await truth("SELECT count(*) FROM shop.orders WHERE order_no IN ('SO-10113', 'SO-10001', 'SO-10002') OR total_amount BETWEEN 100 AND 250");
    const outside = columnCells(TOTAL).map(Number).filter((v) => v < 100 || v > 250).length; // SO-10113 and SO-10002, from the list
    if (rangeTruth !== 20 || outside !== 2) throw new Error(`the range: the database says ${rangeTruth}, and ${outside} rows are outside it`);

    // a third condition, then switched off: it stays in the bar and is not sent
    await click(panelButton("Add condition"), "add condition");
    await condition(2, "status", "equals", "Cancelled");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => filterCount() === "3" && rowsShown(200), "three conditions, any of them");
    await click(filterRows()[2].querySelector('[role="checkbox"]'), "switch the third condition off");
    const offNote = document.querySelector(`${panelSel} [data-filter-note]`).textContent.trim();
    await click(panelButton("Apply"), "apply");
    await waitFor(() => filterCount() === "2" && rowsShown(20), "the condition switched off");
    const switchedOff = {
      note: offNote,
      rows: filterRows().length,
      off: filterRows().map((r) => r.querySelector('[role="checkbox"]').getAttribute("aria-checked")),
      footer: footer(),
    };
    if (switchedOff.rows !== 3 || switchedOff.off.join() !== "true,true,false") throw new Error(`switching a condition off: ${JSON.stringify(switchedOff)}`);
    await stage("table-filter-any", { listBox, listHint, allOf, anyOf, switchedOff });
    await click(panelButton("Clear filter"), "clear filter");
    await waitFor(() => filterCount() === "0" && filterRows().length === 1 && rowsShown(200), "every row again");

    // 6b. Conditions in brackets (ADR 0045): Cancelled orders of 9,000 or more or on the list,
    //     then the other reading, Cancelled or (9,000 or more and on the list). The numbers come
    //     from the database.
    const shownMatches = async (expected, what) => {
      if (expected === 0) await waitFor(() => document.querySelector(`${panelSel} [data-filter-empty]`), what);
      else if (expected <= 200) await waitFor(() => rowsShown(expected) && !document.querySelector(`${panelSel} [data-filter-empty]`), what);
      else {
        await click(await waitFor(countButton, "the count button"), "count matches");
        await waitFor(() => rowCount()?.includes(expected.toLocaleString("en-US")), what);
      }
    };
    await condition(0, "status", "equals", "Cancelled");
    await click(panelButton("Add condition"), "add condition");
    await condition(1, "total_amount", "greaterOrEqual", "9000");
    await click(panelButton("Add condition"), "add condition");
    await choose(filterRows()[2].querySelectorAll("select")[0], "order_no");
    await choose(filterRows()[2].querySelectorAll("select")[1], "in");
    await type(filterRows()[2].querySelector("input"), "SO-10113, SO-10001, SO-10002");
    await click(filterRows()[2].querySelector("[data-filter-bracket]"), "the list in brackets with the amount");
    const bracketed = () =>
      filterRows().map((r) => {
        const spans = [...r.querySelectorAll(":scope > span")].map((x) => x.textContent.trim());
        return `${spans[0]} ${spans[1]}…${spans[spans.length - 1]}`.replace(/\s+/g, " ").trim();
      });
    const groupedAll = bracketed();
    if (groupedAll.join(" | ") !== "Where … | and (… | or …)") throw new Error(`the brackets: ${groupedAll.join(" | ")}`);
    await click(panelButton("Apply"), "apply");
    const listed = "order_no IN ('SO-10113', 'SO-10001', 'SO-10002')";
    const allTruth = await truth(`SELECT count(*) FROM shop.orders WHERE status = 'Cancelled' AND (total_amount >= 9000 OR ${listed})`);
    await waitFor(() => filterCount() === "3", "three conditions applied");
    await shownMatches(allTruth, "Cancelled, and 9,000 or more or on the list");
    await click(matchChoice("any"), "match any");
    const groupedAny = bracketed();
    if (groupedAny.join(" | ") !== "Where … | or (… | and …)") throw new Error(`the brackets, any: ${groupedAny.join(" | ")}`);
    await click(panelButton("Apply"), "apply");
    const anyTruth = await truth(`SELECT count(*) FROM shop.orders WHERE status = 'Cancelled' OR (total_amount >= 9000 AND ${listed})`);
    if (anyTruth === allTruth) throw new Error(`the two readings give the same number, ${anyTruth}: the stage would not tell them apart`);
    await shownMatches(anyTruth, "Cancelled, or 9,000 or more and on the list");
    await stage("table-filter-group", { groupedAll, groupedAny, allTruth, anyTruth, footer: footer() });
    // Out of the brackets again, then cleared.
    await click(filterRows()[2].querySelector("[data-filter-bracket]"), "the list out of the brackets");
    if (filterRows().some((r) => r.dataset.filterGroup)) throw new Error("a group of one row is left");
    await click(panelButton("Clear filter"), "clear filter");
    await waitFor(() => filterCount() === "0" && filterRows().length === 1 && rowsShown(200), "every row again, after the brackets");

    // 7. From the grid: hide the rows that hold a cell's value; show those that hold any of several.
    const hidden = cellText(0, STATUS).trim();
    await selectCell(0, STATUS);
    await rightClick(cellAt(0, STATUS));
    const cellMenu = (await waitFor(() => menuItem("Hide rows with this value") && all(`[role="menu"]${OPEN} [role="menuitem"]`), "cell menu")).map((e) => e.textContent.replace(/\s+/g, " ").trim());
    await click(menuItem("Hide rows with this value"), "hide rows with this value");
    await waitFor(() => filterCount() === "1" && !columnCells(STATUS).includes(hidden), "rows with the value hidden");
    const hideValue = {
      hidden,
      op: filterRows()[0].querySelectorAll("select")[1].value,
      value: filterRows()[0].querySelector("input").value,
      statuses: [...new Set(columnCells(STATUS))].sort(),
    };
    if (hideValue.op !== "notEquals" || hideValue.value !== hidden || hideValue.statuses.length !== 3) throw new Error(`hide rows with this value: ${JSON.stringify(hideValue)}`);
    await click(panelButton("Clear filter"), "clear filter");
    await waitFor(() => filterCount() === "0" && rowsShown(200), "every row again");
    await selectCell(0, STATUS);
    await gridKey("ArrowDown", { shiftKey: true });
    await gridKey("ArrowDown", { shiftKey: true });
    const picked = [0, 1, 2].map((r) => cellText(r, STATUS).trim());
    await rightClick(cellAt(1, STATUS));
    await click(await waitFor(() => menuItem(`Show rows with these ${new Set(picked).size} values`), "show rows with these values"), "show rows with these values");
    await waitFor(() => filterCount() === "1" && new Set(columnCells(STATUS)).size === new Set(picked).size, "rows with any of the values");
    const theseValues = {
      picked,
      op: filterRows()[0].querySelectorAll("select")[1].value,
      list: filterRows()[0].querySelector("input").value,
      statuses: [...new Set(columnCells(STATUS))].sort(),
    };
    if (theseValues.op !== "in" || theseValues.list !== picked.join(", ") || theseValues.statuses.join() !== [...new Set(picked)].sort().join()) {
      throw new Error(`show rows with these values: ${JSON.stringify(theseValues)}`);
    }
    log.push({ stage: "table-filter-grid", cellMenu, hideValue, theseValues, rangeTruth });
    await click(panelButton("Clear filter"), "clear filter");
    await waitFor(() => filterCount() === "0" && new Set(columnCells(STATUS)).size > 3, "every row again");
    await click(document.querySelector(`${panelSel} [aria-label="Hide the filter bar"]`), "hide the filter bar");
    await waitFor(() => !filterBar(), "filter bar hidden");

    // ---- a JSON value opens laid out for reading (PostgreSQL orders, a jsonb column) -------
    const META = 6;
    const openCell = '[data-cell-dialog][data-state="open"]';
    const metaRow = dataRows().findIndex((_, r) => cellText(r, META)?.trim().startsWith("{"));
    const storedJson = cellText(metaRow, META).trim();
    await selectCell(metaRow, META);
    await rightClick(cellAt(metaRow, META));
    await click(await waitFor(() => menuItem("View whole value"), "cell menu"), "view the json value");
    const laidOut = (await waitFor(() => document.querySelector(`${openCell} [data-cell-formatted]`), "json laid out")).textContent;
    const jsonViews = all(`${openCell} [role="radio"]`).map((r) => `${r.getAttribute("aria-checked") === "true" ? "●" : "○"} ${r.textContent.trim()}`);
    await stage("cell-json", { storedJson, laidOut, jsonViews });
    await click(all(`${openCell} [role="radio"]`).find((r) => r.textContent.trim() === "As stored"), "as stored");
    const asStored = (await waitFor(() => document.querySelector(`${openCell} [data-cell-value]`), "the stored text")).value;
    // Only the spacing differs, and the text to edit is the stored one.
    if (!/^\{\n  "channel": "(web|line)"\n\}$/.test(laidOut) || laidOut.replace(/\s+/g, "") !== storedJson.replace(/\s+/g, "") || asStored !== storedJson || jsonViews.join() !== "● Formatted,○ As stored") {
      throw new Error(`the json view is wrong: ${JSON.stringify({ storedJson, laidOut, asStored, jsonViews })}`);
    }
    await click(all(`${openCell} button`).find((b) => b.textContent.trim() === "Cancel"), "close the json value");
    await waitFor(() => all("[data-cell-dialog]").every((d) => d.dataset.state === "closed"), "json value closed");

    // ---- one cell, whole: a note longer than a page shows (MySQL orders) ----------------
    // The row is found with the filter, which this also exercises on MySQL.
    await click(all('[role="tablist"] [role="tab"]').find((x) => x.textContent.includes("orders") && x.textContent.includes("Demo MySQL")), "mysql orders tab");
    await click(await waitFor(() => editState() === "editable" && document.querySelector(`${panelSel} [data-filter-toggle]`), "mysql orders tab"), "filter button");
    await waitFor(filterBar, "filter bar on mysql");
    await condition(0, "id", "equals", "3");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => dataRows().length === 1 && cellText(0, 1) === "SO-10003", "order 3 alone");
    const NOTE = 6;
    const cellDialog = () => document.querySelector("[data-cell-dialog]");
    const wholeBox = () => waitFor(() => cellDialog()?.querySelector("[data-cell-value]"), "the whole value", 15000);
    const shownInGrid = cellText(0, NOTE).length;
    // A double-click on a shortened cell opens the dialog; the value is fetched by the row's key.
    mouse(cellAt(0, NOTE), "dblclick");
    let box = await wholeBox();
    const whole = box.value;
    if (whole.length !== 2502 || !whole.startsWith("บันทึกยาว ") || !whole.endsWith("จบ")) throw new Error(`the whole note should be 2502 characters, got ${whole.length}`);
    const wholeCell = {
      shownInGrid,
      where: cellDialog().querySelector("[data-cell-where]").textContent.trim(),
      size: cellDialog().querySelector("[data-cell-size]").textContent.trim(),
      applyDisabledUntilChanged: cellDialog().querySelector("[data-cell-apply]").disabled,
    };
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value").set.call(box, `${whole} (ตรวจแล้ว)`);
    box.dispatchEvent(new Event("input", { bubbles: true }));
    await sleep(100);
    await stage("cell-whole", { wholeCell });
    // The edit is staged like any other, with the complete original for the concurrency check.
    await click(cellDialog().querySelector("[data-cell-apply]"), "apply the edit");
    await waitFor(() => !cellDialog() && cellAt(0, NOTE)?.dataset.edited === "true", "edit staged");
    const stagedSummary = dirtySummary();
    await click(panelButton("Save"), "save the long value");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`) && cellAt(0, NOTE) && cellAt(0, NOTE).dataset.edited !== "true", "long value saved", 15000);
    // Read it back through the cell's menu.
    await selectCell(0, NOTE);
    await rightClick(cellAt(0, NOTE));
    await click(await waitFor(() => menuItem("View whole value"), "cell menu"), "view whole value");
    box = await wholeBox();
    const savedBack = { length: box.value.length, tail: box.value.slice(-14) };
    if (box.value !== `${whole} (ตรวจแล้ว)`) throw new Error(`the saved note is not what was typed: ${savedBack.length} characters ending ${savedBack.tail}`);
    await click(all("[data-cell-dialog] button").find((b) => b.textContent.trim() === "Cancel"), "close the cell dialog");
    await waitFor(() => !cellDialog(), "cell dialog closed");
    log.push({ stage: "cell-whole-saved", stagedSummary, savedBack });
    await click(panelButton("Clear filter"), "clear the mysql filter");
    await waitFor(() => filterCount() === "0" && dataRows().length > 20, "mysql rows again");
    await click(document.querySelector(`${panelSel} [aria-label="Hide the filter bar"]`), "hide the filter bar");
    await waitFor(() => !filterBar(), "filter bar hidden");

    await click(treeRow("customers"), "mysql customers");
    await waitFor(() => cellText(0, 1) === "สมชาย ใจดี", "customers rows");
    if (editState() !== "editable") throw new Error("customers should be editable");

    // Form view: one row at a time, on the same staged edits as the grid.
    const formView = () => document.querySelector(`${panelSel} [data-form-view]`);
    const formField = (name) => formView()?.querySelector(`[data-form-field="${name}"]`);
    const formPosition = () => formView()?.querySelector("[data-form-position]")?.textContent.trim();
    await click(exact(`${panelSel} [role="radio"]`, "Form"), "the form view");
    await waitFor(() => formView() && formPosition() === "Row 1 of 5", "the first customer as a form");
    const formFirst = { name: formField("name").value, city: formField("city").value, fields: formView().querySelectorAll("[data-form-field]").length };
    if (formFirst.name !== "สมชาย ใจดี" || formFirst.fields !== 5) throw new Error(`the form: ${JSON.stringify(formFirst)}`);
    if (!formField("id").readOnly || !formField("created_at") || formField("name").readOnly) throw new Error("the form's read-only fields");
    await click(formView().querySelector('button[aria-label^="Next row"]'), "next row");
    await waitFor(() => formPosition() === "Row 2 of 5" && formField("name").value === "Ananya Wong", "the second customer");
    // Edit a field: staged when it loses focus, marked, counted, and seen in the grid.
    formField("city").focus();
    await type(formField("city"), "เชียงใหม่");
    formField("city").blur();
    await waitFor(() => dirtySummary()?.includes("1 cell") && formView().textContent.includes("Edited"), "the form's edit staged");
    // ⌥↑ goes back a row; the city of row 1 is untouched.
    formField("name").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", altKey: true, bubbles: true, cancelable: true }));
    await waitFor(() => formPosition() === "Row 1 of 5" && formField("city").value === "กรุงเทพฯ", "back to row 1 with ⌥↑");
    // Escape gives the typing up: nothing more is staged.
    formField("name").focus();
    await type(formField("name"), "typed, then given up");
    formField("name").dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await sleep(150);
    if (formField("name").value !== "สมชาย ใจดี" || !dirtySummary()?.includes("1 cell")) {
      throw new Error(`Escape in the form kept the typing: ${formField("name").value} / ${dirtySummary()}`);
    }
    // NULL from its button, on the first customer's e-mail.
    await click(formView().querySelector('[data-form-null="email"]'), "email to NULL");
    await waitFor(() => formField("email").value === "" && formField("email").placeholder === "NULL" && dirtySummary()?.includes("2 cells"), "email staged as NULL");
    // ⌥↓ from a field being typed in stages it on the way, and the same field has the
    // keyboard on the next row.
    formField("city").focus();
    await type(formField("city"), "ลำปาง");
    formField("city").dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", altKey: true, bubbles: true, cancelable: true }));
    await waitFor(
      () => formPosition() === "Row 2 of 5" && dirtySummary()?.includes("3 cells") && document.activeElement === formField("city"),
      "the typing staged on the way to row 2",
    );
    const formEdits = { summary: dirtySummary(), position: formPosition() };
    await stage("form-view", { formFirst, formEdits });
    await click(exact(`${panelSel} [role="radio"]`, "Data"), "back to the grid");
    await waitFor(() => cellText(1, 2) === "เชียงใหม่" && cellAt(1, 2)?.dataset.edited === "true", "the form's edit in the grid");
    await click(all(`${panelSel} [data-dirty-bar] button`).find((b) => b.textContent.trim() === "Discard"), "discard the form's edits");
    await waitFor(() => !dirtySummary() && cellText(1, 2) === "Chiang Mai", "the form's edits discarded");

    // 0. Escape leaves the cell as it was: nothing is staged
    const cityBefore = cellText(0, 2);
    mouse(cellAt(0, 2), "dblclick");
    const discarded = await waitFor(editor, "cell editor");
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(discarded, "typed, then given up");
    discarded.dispatchEvent(new Event("input", { bubbles: true }));
    await sleep(60);
    editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await waitFor(() => !editor(), "editor closed by Escape");
    await sleep(150);
    if (cellText(0, 2) !== cityBefore || cellAt(0, 2).dataset.edited === "true" || dirtySummary()) {
      throw new Error(`Escape kept the edit: ${cellText(0, 2)} / ${dirtySummary()}`);
    }

    // 1. double-click a cell and type; one undo takes it back, one redo restores it
    mouse(cellAt(0, 2), "dblclick");
    await typeInEditor("เชียงราย");
    await waitFor(() => cellAt(0, 2)?.dataset.edited === "true" && cellText(0, 2) === "เชียงราย", "staged edit");
    const afterTyping = dirtySummary();
    await gridKey("z", { metaKey: true });
    await waitFor(() => cellText(0, 2) === cityBefore && !dirtySummary(), "one undo for one typed edit");
    await gridKey("z", { metaKey: true, shiftKey: true });
    await waitFor(() => cellText(0, 2) === "เชียงราย" && dirtySummary() === afterTyping, "redo of the typed edit");

    // 2. paste a 3x2 block copied from a spreadsheet: quotes, a tab inside a cell, and one row past the end
    let previousClipboard = null;
    try {
      previousClipboard = await invoke("plugin:clipboard-manager|read_text");
    } catch {
      /* the clipboard held no text */
    }
    await invoke("plugin:clipboard-manager|write_text", {
      text: 'Kenji T.\tKyoto\r\n"มาลี ""คนใหม่"""\t"ภูเก็ต\tใต้"\r\nNew Co\tTokyo\r\n',
    });
    await selectCell(3, 1);
    await gridKey("v", { metaKey: true });
    await waitFor(() => document.querySelector(`${panelSel} [data-row-state="inserted"]`), "pasted new row");
    const afterPaste = dirtySummary();
    const pasted = [cellText(3, 1), cellText(3, 2), cellText(4, 1), cellText(4, 2), cellText(5, 1), cellText(5, 2)];

    // 3. undo and redo the paste
    await gridKey("z", { metaKey: true });
    await waitFor(() => !document.querySelector(`${panelSel} [data-row-state="inserted"]`), "undo");
    const afterUndo = dirtySummary();
    await gridKey("z", { metaKey: true, shiftKey: true });
    await waitFor(() => document.querySelector(`${panelSel} [data-row-state="inserted"]`), "redo");

    // 4. add a row with the button and type straight into it
    await click(panelButton("Add row"), "add row");
    await waitFor(() => all(`${panelSel} [data-row-state="inserted"]`).length === 2, "second new row");
    await gridKey("Q");
    await typeInEditor("Quick Shop");
    await waitFor(() => cellText(6, 1) === "Quick Shop", "typed into new row");

    // 5. mark a customer that still has orders for deletion: the review step is mandatory,
    //    the server refuses (foreign key), and nothing at all is saved
    mouse(dataRows()[2].firstElementChild, "mousedown");
    await sleep(80);
    await click(panelButton("Delete selected rows"), "delete rows");
    await waitFor(() => dataRows()[2].dataset.rowState === "deleted", "row marked deleted");
    await stage("mysql-editing", { afterTyping, afterPaste, afterUndo, pasted, beforeSave: dirtySummary() });

    await click(panelButton("Save"), "save");
    const review = await waitFor(() => document.querySelector("[data-review-dialog]"), "review dialog");
    await waitFor(() => review.querySelector("ol li"), "planned statements");
    const planned = [...review.querySelectorAll("ol li")].map((li) => li.textContent.replace(/\s+/g, " ").trim().slice(0, 150));
    await stage("review-dialog", { planned });
    await click(exact("[data-review-dialog] button", "Save changes"), "commit");
    const refused = await waitFor(() => document.querySelector("[data-review-error]"), "foreign key error");
    log.push({ stage: "save-refused", message: refused.textContent.trim() });
    await click(exact("[data-review-dialog] button", "Cancel"), "cancel review");
    await waitFor(() => !document.querySelector("[data-review-dialog]"), "review closed");
    if (cellText(0, 2) !== "เชียงราย" || !dirtySummary()) throw new Error("staged edits were lost after a failed save");

    // 6. restore the row; the remaining small save goes straight through
    mouse(dataRows()[2].firstElementChild, "mousedown");
    await sleep(80);
    await click(panelButton("Restore selected rows"), "restore rows");
    await waitFor(() => !dataRows()[2].dataset.rowState, "row restored");
    await click(panelButton("Save"), "save");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`) && dataRows().length === 7, "saved and reloaded", 15000);
    const savedRows = dataRows().map((r) => [...r.querySelectorAll('[role="gridcell"]')].slice(0, 3).map((c) => c.textContent));
    if (savedRows[0][2] !== "เชียงราย" || savedRows[4][1] !== 'มาลี "คนใหม่"' || savedRows[4][2] !== "ภูเก็ต\tใต้") {
      throw new Error(`saved data does not match what was typed: ${JSON.stringify(savedRows)}`);
    }
    await stage("mysql-saved", { savedRows, stillEdited: all(`${panelSel} [data-edited]`).length });

    // 7. closing a tab with unsaved edits asks first
    mouse(cellAt(1, 2), "dblclick");
    await typeInEditor("temp");
    const tabDirty = !!document.querySelector('[role="tab"][aria-selected="true"] [role="img"]');
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close dirty tab");
    const discard = await waitFor(() => document.querySelector('[role="alertdialog"]'), "discard dialog");
    const discardText = discard.textContent.replace(/\s+/g, " ").trim();
    await click(exact('[role="alertdialog"] button', "Keep editing"), "keep editing");
    await waitFor(() => !document.querySelector('[role="alertdialog"]'), "dialog closed");
    if (cellText(1, 2) !== "temp") throw new Error("edit lost after keeping the tab open");
    await click(panelButton("Discard"), "discard");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`) && cellText(1, 2) === "Chiang Mai", "discarded");
    log.push({ stage: "dirty-tab-guard", tabDirty, discardText });

    // 7b. Columns hidden and moved: a paste fills what is shown, in the order shown, and the
    //     hidden column between them keeps its value in the database.
    const shownHeaders = () => all(`${panelSel} [role="columnheader"] button`).map((b) => b.textContent.trim());
    const headerEl = (name) => all(`${panelSel} [role="columnheader"]`).find((h) => h.querySelector("button")?.textContent.trim() === name);
    const columnsButton = () => document.querySelector(`${panelSel} [data-columns-button]`);
    const chooser = () => document.querySelector(`[data-columns-chooser]${OPEN}`);
    if (shownHeaders().join() !== "id,name,city,email,created_at") throw new Error(`customers columns: ${shownHeaders().join()}`);
    const row0 = { id: cellText(0, 0), name: cellText(0, 1), city: cellText(0, 2), email: cellText(0, 3) };
    await click(columnsButton(), "the columns button");
    await waitFor(chooser, "the column chooser");
    await click(chooser().querySelector('[data-column-choice="city"] input[type="checkbox"]'), "hide city");
    await waitFor(() => shownHeaders().join() === "id,name,email,created_at" && columnsButton().dataset.hiddenColumns === "1", "city hidden");
    const chooserSays = chooser().querySelector("[data-columns-count]").textContent.trim();
    await stage("columns-chooser", { chooserSays, corner: columnsButton().getAttribute("aria-label") });
    await click(columnsButton(), "close the chooser");
    await waitFor(() => !chooser(), "the chooser closed");
    // A header dragged before another, as a mouse would: down on it, moved, released.
    const pointerAt = (target, type, x, y) => target.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, button: 0, pointerId: 1, clientX: x, clientY: y }));
    const dragFrom = headerEl("created_at").getBoundingClientRect();
    const dragOnto = headerEl("name").getBoundingClientRect();
    pointerAt(headerEl("created_at"), "pointerdown", dragFrom.left + 12, dragFrom.top + 10);
    pointerAt(window, "pointermove", dragOnto.left + 6, dragOnto.top + 10);
    await waitFor(() => document.querySelector(`${panelSel} [data-column-drop]`), "the drop mark");
    pointerAt(window, "pointerup", dragOnto.left + 6, dragOnto.top + 10);
    await waitFor(() => shownHeaders().join() === "id,created_at,name,email", "created_at dragged before name");
    await rightClick(headerEl("created_at"));
    await waitFor(() => document.querySelector(`[data-column-menu="created_at"]${OPEN}`), "the header's menu");
    await click(menuItem("Move left"), "move created_at left");
    await waitFor(() => shownHeaders().join() === "created_at,id,name,email", "created_at moved left");
    // Two values pasted at name: the second goes to email, the next column shown, not to city.
    await invoke("plugin:clipboard-manager|write_text", { text: "Paste Name\tpaste@example.com\r\n" });
    await selectCell(0, 2);
    await gridKey("v", { metaKey: true });
    await waitFor(() => cellText(0, 2) === "Paste Name" && cellText(0, 3) === "paste@example.com", "the paste in the columns shown");
    const stagedCells = all(`${panelSel} [data-edited]`).length;
    if (stagedCells !== 2) throw new Error(`the paste staged ${stagedCells} cells, not 2`);
    // A copy takes the columns shown, in their order: id, name, email (city left out).
    await selectCell(0, 1);
    cellAt(0, 3).dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0, shiftKey: true }));
    window.dispatchEvent(new MouseEvent("mouseup"));
    await sleep(60);
    await gridKey("c", { metaKey: true });
    await sleep(200);
    const copiedShown = await invoke("plugin:clipboard-manager|read_text");
    if (copiedShown.replace(/\r?\n$/, "") !== `${row0.id}\tPaste Name\tpaste@example.com`) throw new Error(`copiedShown with columns moved: ${JSON.stringify(copiedShown)}`);
    await click(panelButton("Save"), "save the paste");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`), "the paste saved", 15000);
    const storedRow = (await scratchSql(`SELECT name, city, email FROM customers WHERE id = ${Number(row0.id)}`)).statements[0].results[0].rows[0];
    if (storedRow[0] !== "Paste Name" || storedRow[1] !== row0.city || storedRow[2] !== "paste@example.com") {
      throw new Error(`saved with columns moved: ${JSON.stringify(storedRow)}, city was ${row0.city}`);
    }
    await stage("columns", { shown: shownHeaders(), copiedShown, storedRow });
    // Reset: every column back, in the table's order; the row put back as it was. The chooser
    // is opened from the header's menu this time.
    await rightClick(headerEl("id"));
    await waitFor(() => document.querySelector(`[data-column-menu="id"]${OPEN}`), "the header's menu again");
    await click(menuItem("Choose columns…"), "choose columns from the menu");
    await waitFor(chooser, "the column chooser from the menu");
    await sleep(300); // it must stay open once the menu has handed the focus back
    if (!chooser()) throw new Error("the column chooser closed as the menu closed");
    await click(exact("[data-columns-chooser] button", "Reset order"), "reset the columns");
    await waitFor(() => shownHeaders().join() === "id,name,city,email,created_at" && !columnsButton().dataset.hiddenColumns, "the columns reset");
    await click(columnsButton(), "close the chooser");
    await waitFor(() => !chooser(), "the chooser closed again");
    const sqlText = (v) => (v === "NULL" ? "NULL" : `'${v.replace(/'/g, "''")}'`);
    await scratchSql(`UPDATE customers SET name = ${sqlText(row0.name)}, email = ${sqlText(row0.email)} WHERE id = ${Number(row0.id)}`);
    await click(panelButton(`Refresh (⌘R)`), "read the row again");
    await waitFor(() => cellText(0, 1) === row0.name && cellText(0, 3) === row0.email, "the row as it was");
    log.push({ stage: "columns-reset", row0 });

    // 7c. Several ranges at once (⌘-click): copied when they line up, a filter on the values
    //     of one column, one value pasted into all of them, rows deleted across them.
    const selectedCells = () => all(`${panelSel} [role="gridcell"][aria-selected="true"]`).length;
    // One ⌘-click at a time, as a person makes them: the grid renders between two clicks.
    const cmdDown = async (el) => {
      el.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0, metaKey: true }));
      await sleep(60);
    };
    const names = [0, 2, 4].map((r) => cellText(r, 1));
    await selectCell(0, 1);
    await cmdDown(cellAt(2, 1));
    await cmdDown(cellAt(4, 1));
    window.dispatchEvent(new MouseEvent("mouseup"));
    gridEl().focus();
    await waitFor(() => selectedCells() === 3, "three cells of name selected with ⌘");
    await gridKey("c", { metaKey: true });
    await sleep(200);
    const copiedRanges = await invoke("plugin:clipboard-manager|read_text");
    if (copiedRanges.split(/\r?\n/).join("|") !== names.join("|")) throw new Error(`three ranges copied as ${JSON.stringify(copiedRanges)}`);
    // The three names, as a filter, from the menu of one of them.
    await rightClick(cellAt(2, 1));
    await click(await waitFor(() => menuItem("Show rows with these 3 values"), "the list filter for three ranges"), "show rows with these values");
    await waitFor(() => footer()?.includes("Rows 1–3") && dataRows().length === 3, "the three customers");
    const filteredNames = dataRows().map((row) => row.querySelectorAll('[role="gridcell"]')[1].textContent);
    await click(panelButton("Clear filter"), "clear the filter");
    await waitFor(() => dataRows().length === 7, "every customer again");
    await click(document.querySelector(`${panelSel} [data-filter-toggle]`), "close the filter bar");
    await waitFor(() => !document.querySelector(`${panelSel} [data-filter-bar]`), "the filter bar closed");
    // A fourth range in another column: the four do not line up, so nothing is copied.
    await selectCell(0, 1);
    await cmdDown(cellAt(2, 1));
    await cmdDown(cellAt(4, 1));
    await cmdDown(cellAt(1, 2));
    window.dispatchEvent(new MouseEvent("mouseup"));
    gridEl().focus();
    await waitFor(() => selectedCells() === 4, "four ranges");
    await gridKey("c", { metaKey: true });
    const refusedCopy = (await waitFor(() => withText("[data-sonner-toast]", "cannot be copied together"), "the copy refused")).textContent.replace(/\s+/g, " ").trim();
    if ((await invoke("plugin:clipboard-manager|read_text")) !== copiedRanges) throw new Error("a refused copy changed the clipboard");
    // One value fills all four; a block is refused and changes nothing.
    await invoke("plugin:clipboard-manager|write_text", { text: "Filled" });
    await gridKey("v", { metaKey: true });
    await waitFor(() => [cellText(0, 1), cellText(2, 1), cellText(4, 1), cellText(1, 2)].every((v) => v === "Filled"), "one value in four ranges");
    const filled = all(`${panelSel} [data-edited]`).length;
    if (filled !== 4) throw new Error(`one value pasted into four ranges staged ${filled} cells`);
    await invoke("plugin:clipboard-manager|write_text", { text: "a\tb\r\n" });
    await gridKey("v", { metaKey: true });
    const refusedPaste = (await waitFor(() => withText("[data-sonner-toast]", "cannot be pasted into several ranges"), "the block refused")).textContent.replace(/\s+/g, " ").trim();
    await sleep(150);
    if (all(`${panelSel} [data-edited]`).length !== 4) throw new Error("a refused paste staged cells");
    await stage("multi-range", { copiedRanges, filteredNames, refusedCopy, refusedPaste, filled });
    await click(panelButton("Discard"), "discard the filled cells");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`), "nothing staged");
    // Two rows by their numbers, the second with ⌘: both are marked, the one between them not.
    mouse(dataRows()[1].firstElementChild, "mousedown");
    await sleep(60);
    await cmdDown(dataRows()[3].firstElementChild);
    await sleep(80);
    await click(panelButton("Delete selected rows"), "delete two rows");
    await waitFor(() => dataRows()[1].dataset.rowState === "deleted" && dataRows()[3].dataset.rowState === "deleted", "rows 2 and 4 marked");
    const between = dataRows()[2].dataset.rowState ?? null;
    if (between) throw new Error(`the row between the two was marked ${between}`);
    await click(panelButton("Discard"), "discard the deletions");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`), "nothing marked");
    await selectCell(0, 0);
    log.push({ stage: "multi-range-rows", marked: [1, 3], between });

    // 8. views and keyless tables are read-only, and say why
    await click(treeRow("audit_log"), "keyless table");
    await waitFor(() => document.querySelector(`${panelSel} h1`)?.textContent === "audit_log" && editState(), "audit_log");
    const keyless = editState();
    await click(all("[data-tree-row]").find((r) => rowLabel(r).startsWith("Views (")), "views group");
    await click(await waitFor(() => treeRow("order_totals"), "view row"), "view");
    await waitFor(() => document.querySelector(`${panelSel} h1`)?.textContent === "order_totals" && editState(), "view");
    log.push({ stage: "read-only-objects", keyless, view: editState() });

    // 8b. Smart Paste (MySQL): upsert on the unique order number, with a header row
    await click(treeRow("orders"), "mysql orders for smart paste");
    await waitFor(() => document.querySelector(`${panelSel} h1`)?.textContent === "orders" && editState() === "editable", "orders tab");
    await invoke("plugin:clipboard-manager|write_text", {
      text: [
        "order_no\tStatus\ttotal_amount\tcustomer_id\torder_date\tremark",
        "SO-10001\tCompleted\t999.99\t3\t2026-01-10 12:41:31\tignored",
        "SO-10002\tPending\t278.38\t5\t2026-01-10 14:58:31\tignored",
        "SO-99001\tPending\t10\t1\t2026-11-16 09:00:00\tignored",
        "SO-99002\tPending\tlots\t1\t2026-11-16 09:05:00\tignored",
        "\t\t\t\t\t",
      ].join("\r\n") + "\r\n",
    });
    const smart = () => document.querySelector("[data-smart-paste]");
    const smartButton = (label) => all("[data-smart-paste] button").find((b) => b.textContent.trim().startsWith(label));
    const smartCounts = () => Object.fromEntries(all("[data-smart-count]").map((e) => [e.dataset.smartCount, Number(e.querySelector("b").textContent)]));
    const smartRows = () => all("[data-smart-preview] tbody tr").map((tr) => [...tr.children].map((td) => td.textContent.trim()).join(" | "));

    await click(panelButton("Smart Paste…"), "open smart paste");
    await waitFor(() => document.querySelector("[data-smart-source]"), "clipboard parsed");
    const smartSetup = {
      source: document.querySelector("[data-smart-source]").textContent.trim(),
      headersDetected: all('[data-smart-paste] input[type="checkbox"]')[0].checked,
      mapping: all('[data-smart-paste] select[aria-label^="Table column"]').map((el) => el.value),
      key: document.querySelector("[data-smart-key]").selectedOptions[0]?.textContent,
    };
    await click(smartButton("Preview"), "preview");
    await waitFor(() => document.querySelector("[data-smart-preview]"), "preview result", 15000);
    const badPreview = { counts: smartCounts(), rows: smartRows() };
    if (!smartButton("Run").disabled) throw new Error("Run must be disabled while a row has a problem");
    await stage("smart-paste-problem", { smartSetup, badPreview });

    // fix the source and read the clipboard again
    await invoke("plugin:clipboard-manager|write_text", {
      text:
        "order_no\tStatus\ttotal_amount\tcustomer_id\torder_date\r\n" +
        "SO-10001\tCompleted\t999.99\t3\t2026-01-10 12:41:31\r\n" +
        "SO-10002\tPending\t278.38\t5\t2026-01-10 14:58:31\r\n" +
        "SO-99001\tPending\t10\t1\t2026-11-16 09:00:00\r\n",
    });
    await click(smartButton("Read clipboard"), "re-read clipboard");
    await sleep(300);
    await click(smartButton("Preview"), "preview again");
    await waitFor(() => smartCounts().problems === 0 && smartCounts().insert === 1, "clean preview", 15000);
    const goodPreview = { counts: smartCounts(), rows: smartRows() };
    await stage("smart-paste-preview", { goodPreview });
    await click(smartButton("Run"), "run smart paste");
    await waitFor(() => !smart(), "smart paste finished", 20000);
    // this tab was left sorted and on page 2: sort by id to find the rows that were touched
    const idHeader = () => all(`${panelSel} [role="columnheader"] button`).find((b) => b.textContent.trim() === "id");
    await click(idHeader(), "sort id ascending");
    await waitFor(() => cellText(0, 1) === "SO-10001" && cellText(0, 4) === "Completed" && cellText(0, 5) === "999.99", "updated row visible");
    await click(idHeader(), "sort id descending");
    await waitFor(() => cellText(0, 1) === "SO-99001", "inserted row visible");
    log.push({ stage: "smart-paste-done", updated: ["Completed", "999.99"], inserted: [cellText(0, 1), cellText(0, 4), cellText(0, 5)] });

    // Rows with problems can be left out: the others run, the ones with problems change nothing.
    await invoke("plugin:clipboard-manager|write_text", {
      text:
        "order_no\tStatus\ttotal_amount\tcustomer_id\torder_date\r\n" +
        "SO-99003\tPending\t20\t1\t2026-11-17 09:00:00\r\n" + // new
        "SO-99004\tPending\tlots\t1\t2026-11-17 09:05:00\r\n" + // not a number
        "SO-99001\tCompleted\t10\t1\t2026-11-16 09:00:00\r\n" + // exists: its status changes
        "SO-99005\tPending\t5\t1\t2026-11-17 09:10:00\r\n" + // the same key twice
        "SO-99005\tPending\t6\t1\t2026-11-17 09:15:00\r\n",
    });
    await click(panelButton("Smart Paste…"), "open smart paste again");
    await waitFor(() => document.querySelector("[data-smart-source]"), "clipboard parsed");
    await click(smartButton("Preview"), "preview");
    const problemBox = await waitFor(() => document.querySelector("[data-smart-problems]"), "rows with problems", 15000);
    const smartCheck = (name) => document.querySelector(`[data-smart-check="${name}"]`);
    const listedStatuses = () => all("[data-smart-preview] tbody tr").map((tr) => tr.dataset.smartRow).join(",");
    const skipOffer = {
      counts: smartCounts(),
      box: problemBox.textContent.replace(/\s+/g, " ").trim(),
      runDisabled: smartButton("Run").disabled,
      listed: listedStatuses(),
      // The stored total is 10.00 and the pasted one is 10: the same number, so not a change.
      update: smartRows().find((r) => r.includes("SO-99001")),
    };
    await click(smartCheck("only-problems"), "list only the rows with problems");
    await waitFor(() => listedStatuses() === "invalid,duplicate,duplicate", "only the rows with problems");
    await click(document.querySelector("[data-smart-copy-problems]"), "copy the rows with problems");
    await sleep(300);
    skipOffer.copied = (await invoke("plugin:clipboard-manager|read_text")).split("\n");
    await click(smartCheck("only-problems"), "list every row again");
    await click(smartCheck("skip"), "leave the rows with problems out");
    await waitFor(() => !smartButton("Run").disabled, "run enabled");
    skipOffer.run = smartButton("Run").textContent.replace(/\s+/g, " ").trim();
    skipOffer.countLabel = document.querySelector('[data-smart-count="problems"]').textContent.replace(/\s+/g, " ").trim();
    if (
      JSON.stringify(skipOffer.counts) !== JSON.stringify({ insert: 1, update: 1, unchanged: 0, unmatched: 0, problems: 3 }) ||
      !skipOffer.runDisabled ||
      skipOffer.listed !== "insert,invalid,update,duplicate,duplicate" ||
      !skipOffer.update?.endsWith("| changes status") ||
      skipOffer.copied.length !== 4 ||
      skipOffer.copied[0] !== "order_no\tStatus\ttotal_amount\tcustomer_id\torder_date\tProblem" ||
      !skipOffer.copied[1].startsWith("SO-99004\tPending\tlots\t") ||
      !skipOffer.copied[1].includes("not a number") ||
      !skipOffer.copied[3].startsWith("SO-99005\tPending\t6\t") ||
      // each of the two rows names the other by its line in the pasted block (the header is line 1)
      !skipOffer.copied[2].endsWith("Same key as another pasted row (row 6)") ||
      !skipOffer.copied[3].endsWith("Same key as another pasted row (row 5)") ||
      !skipOffer.run.endsWith("2")
    ) {
      throw new Error(`the offer to leave rows out is wrong: ${JSON.stringify(skipOffer)}`);
    }
    await stage("smart-paste-skip", { skipOffer });
    await click(smartButton("Run"), "run without the rows with problems");
    await waitFor(() => !smart(), "smart paste finished", 20000);
    const skipToast = (await waitFor(() => withText("[data-sonner-toast]", "left out"), "what was left out")).textContent.replace(/\s+/g, " ").trim();
    const skipCheck = await invoke("run_sql", {
      id: (await invoke("list_connections")).find((c) => c.engine === "mysql").id,
      tab: "e2e-check-skip",
      database: "puricat_e2e",
      sql: "SELECT order_no, status, total_amount FROM orders WHERE order_no IN ('SO-99001', 'SO-99003', 'SO-99004', 'SO-99005') ORDER BY order_no",
      options: { maxRows: 10, changeLimit: null },
    });
    await invoke("close_console", { tab: "e2e-check-skip" });
    const afterSkip = skipCheck.statements[0].results[0].rows.map((r) => r.join(" "));
    if (afterSkip.join(" | ") !== "SO-99001 Completed 10.00 | SO-99003 Pending 20.00") throw new Error(`leaving rows out wrote the wrong rows: ${afterSkip.join(" | ")}`);
    log.push({ stage: "smart-paste-skipped", skipToast, afterSkip });

    // 8c. SQL console (MySQL): run a script, confirmation for a destructive statement,
    //     the impact guard, an error, the history, and exports
    // The "New query" button at the end of the tab strip opens on the connection and the
    // database of the tab in front.
    const frontTab = () => document.querySelector('[role="tablist"] [role="tab"][aria-selected="true"]');
    const frontBefore = frontTab().title;
    await click(document.querySelector("[data-new-query]"), "new query button");
    const viaButton = (await waitFor(() => frontTab()?.title.startsWith("Query 1 — ") && frontTab(), "query tab from the button")).title;
    if (viaButton !== "Query 1 — Demo MySQL › puricat_e2e") throw new Error(`the new query button opened “${viaButton}” from “${frontBefore}”`);
    await click(frontTab().querySelector("button"), "close the button's query tab");
    await waitFor(() => !all('[role="tab"]').some((t) => t.title.startsWith("Query 1")), "that tab to close");
    // With two connections open and the welcome tab in front, it asks which one.
    await click(all('[role="tab"]')[0], "welcome tab");
    document.querySelector("[data-new-query]").dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    await waitFor(() => menuItemWith("New query on "), "the connections under the new query button");
    const asked = all(`[role="menu"]${OPEN} [role="menuitem"]`).map((e) => e.textContent.replace(/\s+/g, " ").trim());
    if (asked.length !== 2 || !asked.some((x) => x.endsWith("New query on Demo MySQL")) || !asked.some((x) => x.endsWith("New query on Demo PostgreSQL")))
      throw new Error(`the new query button offered ${JSON.stringify(asked)}`);
    await stage("new-query-menu", { frontBefore, viaButton, asked });
    // ⌘T cannot ask: with the menu closed again it says where to choose, and opens nothing.
    await key("Escape");
    await waitFor(() => !menuItemWith("New query on "), "the menu to close");
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "t", metaKey: true, bubbles: true }));
    const shortcutToast = (await waitFor(() => withText("[data-sonner-toast]", "Several connections are open"), "what ⌘T says with two connections")).textContent.replace(/\s+/g, " ").trim();
    if (all('[role="tab"]').some((t) => t.title.startsWith("Query "))) throw new Error("⌘T opened a query tab without a connection to open it on");
    document.querySelector("[data-new-query]").dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    await waitFor(() => menuItemWith("New query on "), "the menu again");
    await click(menuItemWith("New query on Demo PostgreSQL"), "new query on postgres");
    const viaMenu = (await waitFor(() => frontTab()?.title.startsWith("Query 1 — ") && frontTab(), "query tab from the menu")).title;
    if (viaMenu !== "Query 1 — Demo PostgreSQL") throw new Error(`the menu opened “${viaMenu}”`);
    await click(frontTab().querySelector("button"), "close the menu's query tab");
    await waitFor(() => !all('[role="tab"]').some((t) => t.title.startsWith("Query 1")), "that tab to close");
    await click(all('[role="tab"]').find((t) => t.title === frontBefore), "back to the tab that was in front");
    await waitFor(() => frontTab()?.title === frontBefore, "that tab in front again");
    log.push({ stage: "new-query-button", frontBefore, viaButton, asked, shortcutToast, viaMenu });

    await rightClick(treeRow("Demo MySQL"));
    await click(await waitFor(() => menuItemWith("New query"), "new query menu"), "new query");
    const sqlTab = () => document.querySelector(`${panelSel} [data-sql-tab]`);
    await waitFor(() => sqlTab()?.__editor, "sql editor", 30000);
    const sqlButton = (label) => all(`${panelSel} button`).find((b) => b.textContent.trim().startsWith(label));
    const runSql = async (text) => {
      const before = document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent ?? "";
      sqlTab().__editor.setValue(text);
      await sleep(80);
      await click(sqlButton("Run"), "run sql");
      return before;
    };
    const messages = () => all(`${panelSel} [data-sql-messages] li`).map((li) => ({ status: li.dataset.status, text: li.textContent.replace(/\s+/g, " ").trim().slice(0, 220) }));
    const sqlStatus = () => all(`${panelSel} [data-sql-messages] li`).map((li) => li.dataset.status).join(",");
    const showMessages = () => click(all(`${panelSel} [role="tab"]`).find((b) => b.textContent.trim() === "Messages"), "messages tab");

    await runSql(
      "-- two statements\nSELECT order_no, status, total_amount FROM puricat_e2e.orders WHERE order_no IN ('SO-10001', 'SO-99001') ORDER BY order_no;\nSELECT COUNT(*) AS customers FROM puricat_e2e.customers;",
    );
    await waitFor(() => gridCells().includes("SO-10001"), "sql result rows", 20000);
    const sqlFirst = {
      row: gridCells(),
      tabs: all(`${panelSel} [role="tab"]`).map((b) => b.textContent.replace(/\s+/g, " ").trim()),
      summary: document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent.trim(),
    };
    await stage("sql-console", { sqlFirst });

    // a DELETE without WHERE asks first; cancelling runs nothing
    await runSql("DELETE FROM puricat_e2e.audit_log");
    const sqlConfirm = await waitFor(() => document.querySelector("[data-sql-confirm]"), "destructive confirmation");
    const confirmText = sqlConfirm.textContent.replace(/\s+/g, " ").trim().slice(0, 260);
    await click(exact("[data-sql-confirm] button", "Cancel"), "cancel destructive");
    await waitFor(() => !document.querySelector("[data-sql-confirm]"), "confirmation closed");

    // an UPDATE over the connection's row limit is rolled back, then allowed explicitly
    await runSql("UPDATE puricat_e2e.orders SET note = 'bulk' WHERE id <= 50");
    await waitFor(() => sqlStatus() === "blocked", "impact guard", 20000);
    const blocked = messages();
    await stage("sql-blocked", { confirmText, blocked });
    await click(sqlButton("Run it without the limit"), "run anyway");
    await waitFor(() => sqlStatus() === "ok" && messages()[0].text.includes("50 rows affected"), "large change applied", 20000);
    const allowed = messages();

    // an error is reported with the server's message, and later statements are skipped
    await runSql("SELECT 1;\nSELECT * FROM puricat_e2e.no_such_table;\nSELECT 2");
    await sleep(600);
    await showMessages();
    await waitFor(() => sqlStatus() === "ok,error", "sql error", 20000);
    const failed = { messages: messages(), skipped: withText(`${panelSel} [data-sql-messages] p`, "not run")?.textContent };

    // a transaction the user opens (even behind a comment) is theirs: the impact guard stays
    // out of it, the tab is flagged, the database cannot be switched, and closing asks first
    await runSql("-- held open\nBEGIN;\nUPDATE puricat_e2e.orders SET note = 'tx' WHERE id <= 40");
    const txnBadge = await waitFor(() => document.querySelector(`${panelSel} [data-sql-transaction]`), "transaction badge", 20000);
    const txn = {
      badge: txnBadge.textContent.trim(),
      statuses: sqlStatus(),
      tabFlagged: !!document.querySelector('[role="tab"][aria-selected="true"] [role="img"]'),
      databaseLocked: document.querySelector(`${panelSel} select[aria-label="Database"]`).disabled,
    };
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close tab in transaction");
    const txnDialog = await waitFor(() => document.querySelector('[role="alertdialog"]'), "transaction close dialog");
    txn.dialog = txnDialog.textContent.replace(/\s+/g, " ").trim();
    await stage("sql-transaction", { txn });
    await click(exact('[role="alertdialog"] button', "Keep the tab"), "keep the tab");
    await waitFor(() => !document.querySelector('[role="alertdialog"]'), "dialog closed");
    await runSql("ROLLBACK;\nSELECT COUNT(*) AS still_tx FROM puricat_e2e.orders WHERE note = 'tx'");
    await waitFor(() => !document.querySelector(`${panelSel} [data-sql-transaction]`) && gridCells().join() === "0", "rolled back", 20000);
    txn.afterRollback = {
      tabFlagged: !!document.querySelector('[role="tab"][aria-selected="true"] [role="img"]'),
      databaseLocked: document.querySelector(`${panelSel} select[aria-label="Database"]`).disabled,
    };
    if (txn.statuses !== "ok,ok" || !txn.tabFlagged || !txn.databaseLocked || txn.afterRollback.tabFlagged || txn.afterRollback.databaseLocked) {
      throw new Error(`transaction handling is wrong: ${JSON.stringify(txn)}`);
    }

    // a run that cannot start says so in Messages, not behind the previous result
    await runSql("-- nothing to run");
    const noStatement = await waitFor(() => document.querySelector(`${panelSel} [role="alert"]`), "failure shown");
    txn.failure = noStatement.textContent.trim();

    // history lists what ran on this connection
    await click(document.querySelector(`${panelSel} button[aria-label="History"]`), "history");
    document.querySelector(`${panelSel} button[aria-label="History"]`).dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    const historyMenu = await waitFor(() => document.querySelector("[data-sql-history] [role=menuitem]") && document.querySelector("[data-sql-history]"), "history list");
    const historyItems = [...historyMenu.querySelectorAll("[role=menuitem]")].map((m) => m.textContent.replace(/\s+/g, " ").trim().slice(0, 90));
    // Escape is sent to the menu itself until it is gone: where focus sits at this instant varies.
    await waitFor(() => {
      const menu = document.querySelector("[data-sql-history]");
      menu?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      // Closing counts: the exit animation does not always run when the window is covered.
      return !menu || menu.dataset.state === "closed";
    }, "history closed");

    // exports are written by the backend from the full result
    await runSql("SELECT id, name, city FROM puricat_e2e.customers ORDER BY id");
    await waitFor(() => gridCells().includes("สมชาย ใจดี"), "customers result", 20000);
    const sqlTabId = JSON.parse((await invoke("get_settings")).workspace).tabs.find((x) => x.kind === "sql").id;
    const exported = {};
    for (const format of ["csv", "json", "xlsx"]) {
      exported[format] = await invoke("export_result", { tab: sqlTabId, result: 0, format, path: `__WORK__/export.${format}` });
    }
    log.push({ stage: "sql-more", allowed, failed, txn, historyItems, exported });

    // 8c-2. Through the window what was only tested below it: Stop, a lost connection, a
    //       PostgreSQL query tab, and the confirmation on a Production-labelled connection.
    const mysqlQueryTitle = frontTab().title;
    const scalar = () => gridCells()[0];
    const killer = async (connectionName, database, sql) => {
      const id = (await invoke("list_connections")).find((c) => c.name === connectionName).id;
      await invoke("run_sql", { id, tab: "e2e-killer", database, sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab: "e2e-killer" });
    };
    // Stop: a statement that would run for 30 seconds is stopped from its button, the tab says
    // so, and the next run works on the same tab.
    const stopRun = async (sql, label) => {
      await runSql(sql);
      const stopButton = await waitFor(() => sqlButton("Stop"), `the Stop button (${label})`, 10000);
      await sleep(700);
      const pressed = Date.now();
      await click(stopButton, `stop (${label})`);
      await waitFor(() => !sqlButton("Stop") && sqlStatus() !== "", `the run to end after Stop (${label})`, 15000);
      const stopped = { label, afterMs: Date.now() - pressed, statuses: sqlStatus(), messages: messages() };
      if (stopped.afterMs > 8000) throw new Error(`Stop took ${stopped.afterMs} ms on ${label}`);
      if (stopped.statuses !== "cancelled") throw new Error(`a stopped run reads ${JSON.stringify(stopped)}`);
      return stopped;
    };
    // A lost connection: the server ends the tab's own connection; the next run says so and
    // the one after reconnects.
    const loseConnection = async (connectionName, database, idSql, killSql, label) => {
      await runSql(idSql);
      await waitFor(() => /^\d+$/.test(scalar() ?? ""), `the session id (${label})`, 20000);
      const before = scalar();
      await killer(connectionName, database, killSql(before));
      await runSql("SELECT 41 AS after_kill");
      await waitFor(() => sqlStatus() === "error", `the lost connection reported (${label})`, 20000).catch((e) => {
        throw new Error(`${e.message}: statuses “${sqlStatus()}”, cells ${JSON.stringify(gridCells())}, running ${!!sqlButton("Stop")}, alert “${document.querySelector(`${panelSel} [role="alert"]`)?.textContent ?? ""}”`);
      });
      const reported = all(`${panelSel} [data-sql-messages] li`).map((li) => ({ status: li.dataset.status, text: li.textContent.replace(/\s+/g, " ").trim() }));
      if (!reported[0].text.includes("the connection was lost. Run again to reconnect.") || reported[0].text.includes("https://")) throw new Error(`a lost connection reads ${JSON.stringify(reported)}`);
      await runSql(idSql);
      await waitFor(() => !sqlButton("Stop") && /^\d+$/.test(scalar() ?? "") && scalar() !== before, `a new connection (${label})`, 20000);
      return { label, before, after: scalar(), reported: reported[0].text };
    };

    const mysqlStop = await stopRun("SELECT SLEEP(30) AS slept", "MySQL");
    await runSql("SELECT 7 AS after_stop");
    await waitFor(() => !sqlButton("Stop") && scalar() === "7", "a run after Stop (MySQL)", 20000);
    const mysqlLost = await loseConnection("Demo MySQL", "puricat_e2e", "SELECT CONNECTION_ID() AS cid", (id) => `KILL ${id}`, "MySQL");
    await stage("sql-stop-lost", { mysqlStop, mysqlLost });

    // PostgreSQL: a query tab opened on a database from its menu runs there.
    await dbMenu("Demo PostgreSQL", "puricat_e2e", "New query");
    await waitFor(() => frontTab()?.title.includes("Demo PostgreSQL") && sqlTab()?.__editor, "a PostgreSQL query tab", 30000);
    const pgQueryTitle = frontTab().title;
    await runSql("-- PostgreSQL\nSELECT order_no, status FROM shop.orders WHERE order_no = 'SO-10001';\nSELECT current_database() AS db;");
    await waitFor(() => gridCells().includes("SO-10001"), "PostgreSQL rows in a query tab", 20000);
    const pgSql = {
      title: pgQueryTitle,
      row: gridCells(),
      tabs: all(`${panelSel} [role="tab"]`).map((b) => b.textContent.replace(/\s+/g, " ").trim()),
      summary: document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent.trim(),
    };
    await click(all(`${panelSel} [role="tab"]`).find((b) => b.textContent.trim().startsWith("Result 2")), "the second result");
    await waitFor(() => scalar() === "puricat_e2e", "the database of the PostgreSQL tab");
    // A write inside a transaction the user opened, rolled back: nothing changes.
    await runSql("BEGIN;\nUPDATE shop.orders SET order_no = order_no || '-x' WHERE id <= 3;\nROLLBACK;\nSELECT COUNT(*) AS changed FROM shop.orders WHERE order_no LIKE '%-x'");
    await waitFor(() => !sqlButton("Stop") && scalar() === "0", "the PostgreSQL script, rolled back", 20000);
    await showMessages();
    await waitFor(() => sqlStatus() === "ok,ok,ok,ok", "the PostgreSQL script's messages", 10000);
    pgSql.rolledBack = messages().map((m) => m.text.slice(0, 80));
    const pgStop = await stopRun("SELECT pg_sleep(30)", "PostgreSQL");
    const pgLost = await loseConnection("Demo PostgreSQL", "postgres", "SELECT pg_backend_pid() AS pid", (pid) => `SELECT pg_terminate_backend(${pid})`, "PostgreSQL");
    await stage("sql-postgres", { pgSql, pgStop, pgLost });
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the PostgreSQL query tab");
    await waitFor(() => !all('[role="tab"]').some((t) => t.title === pgQueryTitle), "the PostgreSQL query tab to close");

    // Production: every statement that can change data is confirmed, a read is not, and
    // Cancel runs nothing.
    const prodTest = await create({ name: "Demo Production", host: "127.0.0.1", user: "__MYSQL_USER__", environment: "Production" });
    if (!prodTest.startsWith("Connected to MySQL")) throw new Error(`the Production connection did not test: ${prodTest}`);
    await save();
    await click(await waitFor(() => treeRow("Demo Production"), "the Production connection"), "connect to it");
    await waitFor(() => dbRowOf("Demo Production", "puricat_e2e"), "the databases of the Production connection", 20000);
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await rightClick(treeRow("Demo Production"));
    await click(await waitFor(() => menuItemWith("New query"), "new query on Production"), "new query");
    await waitFor(() => frontTab()?.title.includes("Demo Production") && sqlTab()?.__editor, "a Production query tab", 30000);
    const prodQueryTitle = frontTab().title;
    const prodId = (await invoke("list_connections")).find((c) => c.name === "Demo Production").id;
    const historyCount = async () => (await invoke("list_history", { id: prodId, limit: 50 })).length;
    await runSql("SELECT 1 AS reads_freely");
    await waitFor(() => scalar() === "1" && !document.querySelector("[data-sql-confirm]"), "a read without confirmation", 20000);
    const historyBefore = await historyCount();
    await runSql("UPDATE puricat_e2e.orders SET note = note WHERE id = 1");
    const prodConfirm = await waitFor(() => document.querySelector("[data-sql-confirm]"), "the Production confirmation");
    const prodText = prodConfirm.textContent.replace(/\s+/g, " ").trim();
    if (!prodText.includes("This is a PRODUCTION connection") || !prodText.includes("Changes data or structure")) throw new Error(`the Production confirmation reads: ${prodText}`);
    await stage("sql-production", { prodText });
    await click(exact("[data-sql-confirm] button", "Cancel"), "cancel on Production");
    await waitFor(() => !document.querySelector("[data-sql-confirm]"), "the confirmation closed");
    await sleep(500);
    const historyAfterCancel = await historyCount();
    if (historyAfterCancel !== historyBefore) throw new Error("a cancelled statement on Production was run");
    await runSql("UPDATE puricat_e2e.orders SET note = note WHERE id = 1");
    await click(await waitFor(() => exact("[data-sql-confirm] button", "Run anyway"), "the confirmation again"), "run anyway");
    await waitFor(() => sqlStatus() === "ok", "the confirmed statement", 20000);
    const historyAfterRun = await historyCount();
    if (historyAfterRun !== historyBefore + 1) throw new Error(`history went from ${historyBefore} to ${historyAfterRun}`);
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the Production query tab");
    await waitFor(() => !all('[role="tab"]').some((t) => t.title === prodQueryTitle), "the Production query tab to close");
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await rightClick(treeRow("Demo Production"));
    await click(await waitFor(() => menuItem("Delete…"), "delete the Production connection"), "delete");
    await click(await waitFor(() => exact('[role="alertdialog"] button', "Delete connection"), "the delete confirmation"), "confirm delete");
    await waitFor(() => !treeRow("Demo Production"), "the Production connection gone");
    await click(all('[role="tab"]').find((t) => t.title === mysqlQueryTitle), "back to the MySQL query tab");
    await waitFor(() => frontTab()?.title === mysqlQueryTitle && sqlTab()?.__editor, "the MySQL query tab in front");
    log.push({ stage: "sql-ui-gaps", mysqlStop, mysqlLost, pgSql, pgStop, pgLost, prodText, history: [historyBefore, historyAfterCancel, historyAfterRun] });

    // Server sessions: a statement of another connection is found, stopped, and its session ended.
    const sessionsDialog = () => document.querySelector("[data-sessions-dialog]");
    const sessionRows = () => all("[data-session-row]");
    const mysqlConnId = (await invoke("list_connections")).find((c) => c.name === "Demo MySQL").id;
    const sleeping = invoke("run_sql", { id: mysqlConnId, tab: "e2e-sleeper", database: "puricat_e2e", sql: "SELECT SLEEP(30) AS puricat_e2e_sleeper", options: { maxRows: 10, changeLimit: null } });
    const sleepStarted = Date.now();
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await rightClick(treeRow("Demo MySQL"));
    await click(await waitFor(() => menuItem("Server sessions…"), "the sessions item"), "server sessions");
    await waitFor(() => sessionsDialog() && sessionRows().length > 0, "the sessions of the server", 20000);
    const ownSessionRow = sessionRows().find((r) => r.textContent.includes("this window"));
    if (!ownSessionRow) throw new Error("the session reading the list is not marked");
    await type(sessionsDialog().querySelector("[data-sessions-search]"), "puricat_e2e_sleeper");
    const sleeperRow = await waitFor(() => {
      if (sessionRows().length === 0) click(sessionsDialog().querySelector('button[aria-label="Refresh"]'), "refresh");
      return sessionRows().find((r) => r.textContent.includes("SLEEP(30)"));
    }, "the sleeping statement in the list", 20000);
    const sleeperId = Number(sleeperRow.dataset.sessionRow);
    await click(sleeperRow, "pick the session");
    await click(await waitFor(() => sessionsDialog().querySelector("[data-session-stop]:not([disabled])"), "the stop button"), "stop query");
    const stopStatement = (await waitFor(() => sessionsDialog().querySelector("[data-session-statement]"), "the statement")).textContent.trim();
    if (stopStatement !== `KILL QUERY ${sleeperId}`) throw new Error(`the stop statement is ${stopStatement}`);
    await stage("sessions-stop", { sleeperId, stopStatement });
    await click(sessionsDialog().querySelector("[data-session-run]"), "run the stop");
    const sleptOutcome = await sleeping;
    const sleptMs = Date.now() - sleepStarted;
    if (sleptMs > 20000) throw new Error(`the stopped statement ran ${sleptMs} ms`);
    // Now idle: it shows once idle sessions are shown, and ending it closes the connection.
    // An idle session has no query to match: find it by its id.
    await type(sessionsDialog().querySelector("[data-sessions-search]"), String(sleeperId));
    await click(withText("[data-sessions-dialog] label", "Show idle sessions")?.querySelector('[role="switch"]'), "show idle sessions");
    const idleRow = await waitFor(() => {
      const row = all("[data-session-row]").find((r) => Number(r.dataset.sessionRow) === sleeperId);
      if (!row || !/Sleep/.test(row.textContent)) click(sessionsDialog().querySelector('button[aria-label="Refresh"]'), "refresh");
      return row && /Sleep/.test(row.textContent) && row;
    }, "the session, now idle", 20000);
    await click(idleRow, "pick it again");
    await click(await waitFor(() => sessionsDialog().querySelector("[data-session-end]"), "the end button"), "end session");
    const endStatement = (await waitFor(() => sessionsDialog().querySelector("[data-session-statement]"), "the end statement")).textContent.trim();
    if (endStatement !== `KILL CONNECTION ${sleeperId}`) throw new Error(`the end statement is ${endStatement}`);
    await click(sessionsDialog().querySelector("[data-session-run]"), "run the end");
    await waitFor(() => !all("[data-session-row]").some((r) => Number(r.dataset.sessionRow) === sleeperId), "the ended session gone from the list", 20000);
    await invoke("close_console", { tab: "e2e-sleeper" });
    await click(sessionsDialog().querySelector('button[aria-label="Close"]'), "close the sessions dialog");
    await waitFor(() => !sessionsDialog(), "the sessions dialog to close");
    log.push({ stage: "sessions", sleeperId, stopStatement, endStatement, sleptMs, sleptStatus: sleptOutcome.statements?.[0]?.status });

    // New table: a form of columns, the statement shown before it runs, the table opened after.
    const newTableDialog = () => document.querySelector("[data-new-table]");
    const columnRow = (i) => newTableDialog().querySelector(`[data-table-column="${i}"]`);
    const inRow = (i, label) => columnRow(i).querySelector(`[aria-label="${label}"]`);
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await dbMenu("Demo MySQL", "puricat_e2e", "New table…");
    await waitFor(() => newTableDialog() && columnRow(1), "the table form with its first columns", 20000);
    const formStart = { id: inRow(0, "Column").value, type: inRow(0, "Type").value, key: inRow(0, "Primary key").checked, auto: inRow(0, "Auto").checked };
    if (JSON.stringify(formStart) !== '{"id":"id","type":"INT","key":true,"auto":true}') throw new Error(`the form starts with ${JSON.stringify(formStart)}`);
    await type(newTableDialog().querySelector("[data-new-table-name]"), "e2e_new_table");
    await type(inRow(1, "Column"), "ชื่อสินค้า");
    await type(inRow(1, "Length"), "120");
    await click(newTableDialog().querySelector("[data-new-table-add]"), "add a column");
    await setChoice(inRow(2, "Type"), "DECIMAL");
    await type(inRow(2, "Column"), "price");
    await setChoice(inRow(2, "Default"), "value");
    await type(await waitFor(() => columnRow(2).querySelector('input[aria-label="Value"]'), "the default value field"), "0");
    await click(newTableDialog().querySelector("[data-new-table-add]"), "add another column");
    await setChoice(inRow(3, "Type"), "DATETIME");
    await type(inRow(3, "Column"), "placed");
    await setChoice(inRow(3, "Default"), "currentTimestamp");
    const expectedTable = "CREATE TABLE `puricat_e2e`.`e2e_new_table` (\n  `id` INT UNSIGNED NOT NULL AUTO_INCREMENT,\n  `ชื่อสินค้า` VARCHAR(120) NOT NULL,\n  `price` DECIMAL(12, 2) NOT NULL DEFAULT '0',\n  `placed` DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,\n  PRIMARY KEY (`id`)\n)";
    const newTablePlan = await waitFor(() => newTableDialog().querySelector("[data-ddl-preview]:not([aria-busy=true])")?.textContent === expectedTable && expectedTable, "the CREATE TABLE statement", 15000).catch(() => {
      throw new Error(`the table form shows: ${newTableDialog().querySelector("[data-ddl-preview], [data-ddl-preview-empty]")?.textContent}`);
    });
    await stage("new-table", { formStart, newTablePlan });
    await click(newTableDialog().querySelector("[data-new-table-create]"), "create the table");
    await waitFor(() => !newTableDialog(), "the table form to close", 15000);
    await waitFor(() => frontTab()?.title.startsWith("e2e_new_table") && activePanel()?.querySelector('[role="grid"]'), "the new table opened", 20000);
    const createdTable = await invoke("describe_table", { id: mysqlConnId, table: { database: "puricat_e2e", schema: null, name: "e2e_new_table" } });
    const createdColumns = createdTable.columns.map((c) => c.name).join(",");
    if (createdColumns !== "id,ชื่อสินค้า,price,placed" || createdTable.primaryKey.join() !== "id") throw new Error(`the server has ${createdColumns} / ${createdTable.primaryKey}`);
    // Change table: rename a column, drop one (typed confirmation), add one, make an index.
    const alterDialog = () => document.querySelector("[data-alter-table]");
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await rightClick(await waitFor(() => treeRow("e2e_new_table"), "the new table in the explorer", 15000));
    await click(await waitFor(() => menuItem("Change table…"), "the change item"), "change table");
    await waitFor(() => alterDialog()?.querySelector('[data-existing-column="price"]'), "the table's columns in the change form", 20000);
    await type(alterDialog().querySelector('[data-existing-column="price"] input'), "unit_price");
    await click(alterDialog().querySelector('[data-drop-column="placed"]'), "drop placed");
    await click(alterDialog().querySelector("[data-alter-add-column]"), "add a column");
    await setChoice(await waitFor(() => alterDialog().querySelector('[data-table-column="0"] [aria-label="Type"]'), "the added column's type"), "INT");
    await type(alterDialog().querySelector('[data-table-column="0"] [aria-label="Column"]'), "qty");
    await click(alterDialog().querySelector("[data-alter-add-index]"), "add an index");
    await click(await waitFor(() => alterDialog().querySelector('[data-new-index="0"] [data-index-column="ชื่อสินค้า"]'), "the index's columns"), "index on the name");
    await click(withText('[data-new-index="0"] label', "Unique").querySelector("input"), "unique");
    const expectedAlter = "ALTER TABLE `puricat_e2e`.`e2e_new_table`\n  ADD COLUMN `qty` INT NULL,\n  RENAME COLUMN `price` TO `unit_price`,\n  DROP COLUMN `placed`,\n  ADD UNIQUE INDEX (`ชื่อสินค้า`)";
    await waitFor(() => alterDialog().querySelector("[data-ddl-preview]:not([aria-busy=true])")?.textContent === expectedAlter, "the ALTER TABLE statement", 15000).catch(() => {
      throw new Error(`the change form shows: ${alterDialog().querySelector("[data-ddl-preview], [data-ddl-preview-empty]")?.textContent}`);
    });
    const applyBeforeConfirm = alterDialog().querySelector("[data-alter-apply]").disabled;
    await type(alterDialog().querySelector("[data-alter-confirm]"), "e2e_new_table");
    await waitFor(() => !alterDialog().querySelector("[data-alter-apply]").disabled, "apply enabled once the name is typed");
    await stage("alter-table", { applyBeforeConfirm, expectedAlter });
    if (!applyBeforeConfirm) throw new Error("the change could be applied before the table's name was typed");
    await click(alterDialog().querySelector("[data-alter-apply]"), "apply the changes");
    await waitFor(() => !alterDialog(), "the change form to close", 15000);
    const altered = await invoke("describe_table", { id: mysqlConnId, table: { database: "puricat_e2e", schema: null, name: "e2e_new_table" } });
    const alteredColumns = altered.columns.map((c) => c.name).join(",");
    const alteredIndexes = (await invoke("table_indexes", { id: mysqlConnId, table: { database: "puricat_e2e", schema: null, name: "e2e_new_table" } })).map((i) => `${i.name}:${i.unique}:${i.columns.join("+")}`).join(" ");
    if (alteredColumns !== "id,ชื่อสินค้า,unit_price,qty") throw new Error(`after the change the server has ${alteredColumns}`);
    if (!/^PRIMARY:true:id \S+:true:ชื่อสินค้า$/.test(alteredIndexes)) throw new Error(`after the change the indexes are ${alteredIndexes}`);
    log.push({ stage: "alter-table-done", alteredColumns, alteredIndexes });
    // Change a column that is there (type, default, comment) and make a foreign key to another table.
    const newTableRef = { database: "puricat_e2e", schema: null, name: "e2e_new_table" };
    const openAlter = async (what) => {
      await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
      await rightClick(await waitFor(() => treeRow("e2e_new_table"), "the table in the explorer", 15000));
      await click(await waitFor(() => menuItem("Change table…"), "the change item"), "change table");
      await waitFor(() => alterDialog()?.querySelector('[data-existing-column="qty"]'), `the change form ${what}`, 20000);
    };
    await openAlter("for a column change");
    await click(alterDialog().querySelector('[data-change-column="qty"]'), "change qty");
    const qtyEdit = () => alterDialog().querySelector('[data-column-edit="qty"]');
    await setChoice(await waitFor(() => qtyEdit()?.querySelector("[data-column-edit-type]"), "the column's change fields"), "INT");
    await click(withText('[data-column-edit="qty"] label', "Unsigned").querySelector("input"), "unsigned");
    await setChoice(qtyEdit().querySelector("[data-column-edit-default]"), "value");
    await type(await waitFor(() => qtyEdit().querySelector("[data-column-edit-default-value]"), "the default value field"), "1");
    await type(qtyEdit().querySelector("[data-column-edit-comment]"), "how many");
    const renameWhileChanging = alterDialog().querySelector('[data-existing-column="qty"] input').disabled;
    await click(alterDialog().querySelector("[data-alter-add-foreign-key]"), "add a foreign key");
    const fkDraft = () => alterDialog().querySelector('[data-new-foreign-key="0"]');
    await click(await waitFor(() => fkDraft()?.querySelector('[data-fk-column="qty"]'), "the key's columns"), "key on qty");
    await waitFor(() => fkDraft().querySelector('[data-fk-table] option[value="customers"]'), "the tables to refer to", 15000);
    const applyUnfinishedKey = alterDialog().querySelector("[data-alter-apply]").disabled;
    await setChoice(fkDraft().querySelector("[data-fk-table]"), "customers");
    await click(await waitFor(() => fkDraft().querySelector('[data-fk-ref-column="id"]'), "the customers' columns", 15000), "refers to id");
    await setChoice(fkDraft().querySelector('[data-fk-action="onDelete"]'), "setNull");
    const expectedChange =
      "ALTER TABLE `puricat_e2e`.`e2e_new_table`\n  MODIFY COLUMN `qty` INT UNSIGNED NULL DEFAULT '1' COMMENT 'how many',\n  ADD FOREIGN KEY (`qty`) REFERENCES `puricat_e2e`.`customers` (`id`) ON DELETE SET NULL ON UPDATE NO ACTION";
    await waitFor(() => alterDialog().querySelector("[data-ddl-preview]:not([aria-busy=true])")?.textContent === expectedChange, "the column change statement", 15000).catch(() => {
      throw new Error(`the change form shows: ${alterDialog().querySelector("[data-ddl-preview], [data-ddl-preview-empty]")?.textContent}`);
    });
    await stage("alter-column", { renameWhileChanging, applyUnfinishedKey, expectedChange });
    if (!renameWhileChanging) throw new Error("a column could be renamed and changed in one go");
    if (!applyUnfinishedKey) throw new Error("the change could be applied with an unfinished foreign key");
    await waitFor(() => !alterDialog().querySelector("[data-alter-apply]").disabled, "apply enabled");
    await click(alterDialog().querySelector("[data-alter-apply]"), "apply the column change");
    await waitFor(() => !alterDialog(), "the change form to close", 15000);
    const qtyDef = (await invoke("column_definitions", { id: mysqlConnId, table: newTableRef })).find((c) => c.name === "qty");
    const madeKeys = await invoke("foreign_keys", { id: mysqlConnId, table: newTableRef });
    if (qtyDef.columnType !== "int unsigned" || qtyDef.default !== "1" || qtyDef.comment !== "how many" || !qtyDef.nullable) throw new Error(`qty is now ${JSON.stringify(qtyDef)}`);
    if (madeKeys.length !== 1 || madeKeys[0].references.name !== "customers" || madeKeys[0].onDelete !== "setNull") throw new Error(`the keys are ${JSON.stringify(madeKeys)}`);
    // The key shows in the form, and dropping it needs no typed name.
    await openAlter("for dropping the key");
    await click(await waitFor(() => alterDialog().querySelector(`[data-drop-foreign-key="${madeKeys[0].name}"]`), "the key in the form"), "drop the key");
    const expectedDropKey = `ALTER TABLE \`puricat_e2e\`.\`e2e_new_table\`\n  DROP FOREIGN KEY \`${madeKeys[0].name}\``;
    await waitFor(() => alterDialog().querySelector("[data-ddl-preview]:not([aria-busy=true])")?.textContent === expectedDropKey, "the drop key statement", 15000).catch(() => {
      throw new Error(`the change form shows: ${alterDialog().querySelector("[data-ddl-preview], [data-ddl-preview-empty]")?.textContent}`);
    });
    await waitFor(() => !alterDialog().querySelector("[data-alter-apply]").disabled, "apply enabled without a typed name");
    await click(alterDialog().querySelector("[data-alter-apply]"), "apply the key drop");
    await waitFor(() => !alterDialog(), "the change form to close", 15000);
    const keysLeft = await invoke("foreign_keys", { id: mysqlConnId, table: newTableRef });
    if (keysLeft.length !== 0) throw new Error(`keys left: ${JSON.stringify(keysLeft)}`);
    log.push({ stage: "alter-column-done", qty: qtyDef.columnType, key: madeKeys[0].name, keysLeft: keysLeft.length });
    // Put things back for the later stages: the table goes, and so does its tab.
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the new table's tab");
    await invoke("run_sql", { id: mysqlConnId, tab: "e2e-drop-new", database: "puricat_e2e", sql: "DROP TABLE puricat_e2e.e2e_new_table", options: { maxRows: 10, changeLimit: null } });
    await invoke("close_console", { tab: "e2e-drop-new" });
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await dbMenu("Demo MySQL", "puricat_e2e", "Refresh");
    await waitFor(() => !treeRow("e2e_new_table"), "the dropped table gone from the explorer", 15000);

    // Find in database: a value in any table (each read once on the server), a result opened
    // as its table filtered to the rows that were counted; an exact value; then names.
    const findDialog = () => document.querySelector("[data-find-dialog]");
    const findTables = () => all("[data-find-table]").map((r) => r.dataset.findTable);
    const findDone = () => findDialog()?.querySelector('[data-find-status="done"]');
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await dbMenu("Demo MySQL", "puricat_e2e", "Find in database…");
    await waitFor(() => findDialog()?.querySelector("[data-find-text]"), "the find dialog");
    // The text box has the focus: one can type at once.
    await waitFor(() => document.activeElement?.hasAttribute("data-find-text"), "the focus in the text box");
    await type(findDialog().querySelector("[data-find-text]"), "ข้าวหอม");
    await click(findDialog().querySelector("[data-find-start]"), "find");
    await waitFor(findDone, "the search to finish", 30000);
    const foundTables = findTables();
    const foundColumns = all("[data-find-column]").map((b) => b.textContent.replace(/\s+/g, " ").trim());
    const findSummary = findDone().textContent.trim();
    await stage("find-data", { foundTables, foundColumns, findSummary });
    if (foundTables.join() !== "customers,products") throw new Error(`found in ${foundTables}`);
    if (foundColumns.join("|") !== "name · 1|title · 1") throw new Error(`found in the columns ${foundColumns.join("|")}`);
    await click(findDialog().querySelector('[data-find-table="products"] [data-find-column="title"]'), "open products where the title holds it");
    await waitFor(() => !findDialog(), "the find dialog to close");
    await waitFor(
      () => frontTab()?.title.startsWith("products") && activePanel()?.querySelector("[data-filter-bar]") && dataRows().length === 1 && gridCells().join(" ").includes("ข้าวหอมมะลิ"),
      "products filtered to the row found",
      20000,
    );
    const findOpened = { title: frontTab().title, rows: dataRows().length, footer: footer() };
    await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the products tab");
    // The place's last search comes back with the dialog; then an exact value.
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await dbMenu("Demo MySQL", "puricat_e2e", "Find in database…");
    await waitFor(() => findDialog()?.querySelector('[data-find-table="customers"]'), "the last search kept");
    await setChoice(findDialog().querySelector("[data-find-mode]"), "equals");
    await type(findDialog().querySelector("[data-find-text]"), "245.5");
    await click(findDialog().querySelector("[data-find-start]"), "find exactly");
    await waitFor(() => findDone() && findDialog().querySelector('[data-find-table="products"] [data-find-column="price"]'), "the exact value found", 30000);
    const exactColumns = all('[data-find-table="products"] [data-find-column]').map((b) => b.dataset.findColumn);
    if (exactColumns.join() !== "price") throw new Error(`245.5 found in products.${exactColumns}`);
    // Names: the tables and columns whose name holds the text.
    await click(exact("[data-find-dialog] [role=\"radio\"]", "Names"), "look in names");
    await type(findDialog().querySelector("[data-find-text]"), "ORDER_N");
    await click(findDialog().querySelector("[data-find-start]"), "find names");
    const namesFound = (await waitFor(() => findDialog().querySelector('[data-find-name="orders"]'), "the orders table by its column's name", 15000)).textContent.replace(/\s+/g, " ").trim();
    const nameRows = all("[data-find-name]").map((r) => r.dataset.findName);
    await stage("find-names", { findOpened, exactColumns, namesFound, nameRows });
    if (nameRows.join() !== "orders" || !namesFound.includes("order_no")) throw new Error(`names: ${nameRows} / ${namesFound}`);
    await click(findDialog().querySelector('[data-find-name="orders"]'), "open orders");
    await waitFor(() => !findDialog() && frontTab()?.title.startsWith("orders"), "the orders tab in front");
    log.push({ stage: "find-done", foundTables, findOpened, exactColumns, nameRows });

    // Copy rows to another connection: MySQL's customers into a PostgreSQL table made for the
    // test; the columns pair by name (the ones it lacks are not copied), the first rows are
    // checked, then copied; PostgreSQL then holds as many rows as MySQL.
    const pgConn = (await invoke("list_connections")).find((c) => c.name === "Demo PostgreSQL").id;
    const sqlOn = async (id, sql, tab) => {
      const outcome = await invoke("run_sql", { id, tab, database: "puricat_e2e", sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab });
      return outcome.statements[0];
    };
    await sqlOn(pgConn, "CREATE TABLE shop.copied (id integer PRIMARY KEY, name text NOT NULL, city text)", "e2e-copy-make");
    const mysqlCustomers = (await sqlOn(mysqlConnId, "SELECT COUNT(*) FROM customers", "e2e-copy-source")).results[0].rows[0][0];
    const copyDialog = () => document.querySelector("[data-copy-rows]");
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await rightClick(await waitFor(() => treeRow("customers"), "customers in the explorer"));
    await click(await waitFor(() => menuItem("Copy rows to…"), "the copy item"), "copy rows to");
    await setChoice(await waitFor(() => copyDialog()?.querySelector("[data-copy-connection]"), "the copy dialog"), pgConn);
    await setChoice(await waitFor(() => copyDialog().querySelector('[data-copy-database] option[value="puricat_e2e"]') && copyDialog().querySelector("[data-copy-database]"), "the PostgreSQL databases", 20000), "puricat_e2e");
    await setChoice(await waitFor(() => copyDialog().querySelector('[data-copy-schema] option[value="shop"]') && copyDialog().querySelector("[data-copy-schema]"), "its schemas", 20000), "shop");
    await setChoice(await waitFor(() => copyDialog().querySelector('[data-copy-table] option[value="copied"]') && copyDialog().querySelector("[data-copy-table]"), "its tables", 20000), "copied");
    await waitFor(() => copyDialog().querySelector('[data-copy-column="email"] select'), "the columns paired", 20000);
    const paired = all("[data-copy-column]").map((r) => `${r.dataset.copyColumn}>${r.querySelector("select")?.value || "-"}`).join(" ");
    if (!exact('[data-copy-rows] [role="radio"]', "Stop the copy")) throw new Error("the copy's choice does not say “Stop the copy”");
    await click(exact('[data-copy-rows] [role="radio"]', "Upsert"), "upsert on the key");
    await click(copyDialog().querySelector("[data-copy-check]"), "check the first rows");
    await waitFor(() => copyDialog().querySelector("[data-copy-preview]"), "the first rows checked", 20000);
    const copyCheck = Object.fromEntries(all("[data-copy-count]").map((e) => [e.dataset.copyCount, e.querySelector("b").textContent]));
    await click(copyDialog().querySelector("[data-copy-run]"), "copy the rows");
    await waitFor(() => copyDialog().querySelector('[data-copy-report="done"]'), "the copy to finish", 30000);
    const copied = Object.fromEntries(all("[data-copy-written]").map((e) => [e.dataset.copyWritten, e.querySelector("b").textContent]));
    const inPostgres = (await sqlOn(pgConn, "SELECT count(*), count(*) FILTER (WHERE name = 'สมชาย ใจดี') FROM shop.copied", "e2e-copy-count")).results[0].rows[0].join(" ");
    await stage("copy-rows", { paired, mysqlCustomers, copyCheck, copied, inPostgres });
    if (paired !== "id>id name>name city>city email>- created_at>-") throw new Error(`the columns paired as ${paired}`);
    if (copyCheck.insert !== mysqlCustomers || copied.inserted !== mysqlCustomers || copied.failed !== "0") throw new Error(`checked ${JSON.stringify(copyCheck)}, copied ${JSON.stringify(copied)}, of ${mysqlCustomers}`);
    if (inPostgres !== `${mysqlCustomers} 1`) throw new Error(`PostgreSQL holds ${inPostgres}`);
    await click(copyDialog().querySelector("[data-copy-close]"), "close the copy report");
    await waitFor(() => !copyDialog(), "the copy dialog closed");
    await sqlOn(pgConn, "DROP TABLE shop.copied", "e2e-copy-drop");
    log.push({ stage: "copy-rows-done", copied, inPostgres });

    // Structure compare: the demo database (A) with one built from it with differences (B):
    // customers the same, products with a longer title and a column more, the rest missing.
    for (const sql of [
      "CREATE DATABASE puricat_e2e_cmp",
      "CREATE TABLE puricat_e2e_cmp.customers LIKE puricat_e2e.customers",
      "CREATE TABLE puricat_e2e_cmp.products LIKE puricat_e2e.products",
      "ALTER TABLE puricat_e2e_cmp.products MODIFY title VARCHAR(200) NOT NULL, ADD extra INT",
    ]) {
      await sqlOn(mysqlConnId, sql, "e2e-cmp-make");
    }
    const compareDialog = () => document.querySelector("[data-compare]");
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "menus closed");
    await dbMenu("Demo MySQL", "puricat_e2e", "Compare structure…");
    await setChoice(
      await waitFor(() => compareDialog()?.querySelector('[data-compare-database] option[value="puricat_e2e_cmp"]') && compareDialog().querySelector("[data-compare-database]"), "the databases to compare with", 20000),
      "puricat_e2e_cmp",
    );
    await click(compareDialog().querySelector("[data-compare-run]"), "compare");
    await waitFor(() => compareDialog().querySelector("[data-compare-summary]"), "the comparison", 20000);
    const compareCounts = Object.fromEntries(all("[data-compare-count]").map((e) => [e.dataset.compareCount, e.querySelector("b").textContent]));
    const onlyInA = compareDialog().querySelector('[data-compare-only="a"]')?.textContent.replace(/\s+/g, " ").trim() ?? "";
    const differs = all("[data-compare-table]").map((s) => s.dataset.compareTable);
    const productColumns = all('[data-compare-table="products"] [data-compare-column]').map((r) => r.textContent.replace(/\s+/g, " ").trim());
    await stage("compare", { compareCounts, onlyInA, differs, productColumns });
    if (differs.join() !== "products" || compareCounts.same !== "1") throw new Error(`compared as ${JSON.stringify({ differs, compareCounts })}`);
    if (!onlyInA.includes("orders") || !onlyInA.includes("order_totals")) throw new Error(`only in A: ${onlyInA}`);
    if (productColumns.length !== 2 || !productColumns[0].startsWith("title") || !productColumns[0].includes("varchar(200)") || !productColumns[1].startsWith("extra")) {
      throw new Error(`the products columns compared as ${JSON.stringify(productColumns)}`);
    }
    // The script that makes B like A opens cmpUnrun in a query tab of B. Run there, B compares
    // alike but for what the script leaves as notes: B's own column, and the view.
    await click(compareDialog().querySelector('[data-compare-script="b"]'), "script to make B like A");
    await waitFor(() => !compareDialog(), "the compare closed for the script", 20000);
    const cmpToast = (await waitFor(() => withText("[data-sonner-toast]", "Opened a script in a query tab of"), "the script's toast")).textContent.replace(/\s+/g, " ").trim();
    await waitFor(() => sqlTab()?.__editor?.getValue().startsWith("-- PuriCat structure compare"), "the script in a query tab", 20000);
    const cmpTab = frontTab().title;
    const cmpText = sqlTab().__editor.getValue();
    const cmpDatabase = document.querySelector(`${panelSel} select[aria-label="Database"]`)?.value;
    const cmpCount = Number(/: (\d+) statements? to read/.exec(cmpToast)?.[1] ?? 0);
    const cmpUnrun = !document.querySelector(`${panelSel} [data-sql-messages] li`);
    for (const piece of [
      "-- Target: Demo MySQL › puricat_e2e_cmp\n-- Source: Demo MySQL › puricat_e2e\n",
      "CREATE TABLE `puricat_e2e_cmp`.`orders` (",
      "MODIFY COLUMN `title` varchar(160)",
      "REFERENCES `puricat_e2e_cmp`.`customers` (`id`)",
      "-- ALTER TABLE `puricat_e2e_cmp`.`products` DROP COLUMN `extra`;",
      "-- View order_totals: only the source has it.",
    ]) {
      if (!cmpText.includes(piece)) throw new Error(`the script has no ${JSON.stringify(piece)}:\n${cmpText}`);
    }
    if (cmpDatabase !== "puricat_e2e_cmp" || !cmpUnrun || cmpCount < 3) throw new Error(`the script tab: ${JSON.stringify({ cmpTab, cmpDatabase, cmpUnrun, cmpToast })}`);
    await stage("compare-script", { cmpToast, cmpTab, cmpDatabase, cmpCount, scriptLines: cmpText.split("\n").length });
    await click(sqlButton("Run"), "run the script");
    await sleep(600);
    await showMessages();
    await waitFor(() => sqlStatus() === Array(cmpCount).fill("ok").join(","), "the script ran", 30000);
    const cmpRan = messages().map((m) => `${m.status}: ${m.text.slice(0, 60)}`);
    await dbMenu("Demo MySQL", "puricat_e2e", "Compare structure…");
    await setChoice(
      await waitFor(() => compareDialog()?.querySelector('[data-compare-database] option[value="puricat_e2e_cmp"]') && compareDialog().querySelector("[data-compare-database]"), "the databases to compare with again", 20000),
      "puricat_e2e_cmp",
    );
    await click(compareDialog().querySelector("[data-compare-run]"), "compare again");
    await waitFor(() => compareDialog().querySelector("[data-compare-summary]"), "the comparison after the script", 20000);
    const cmpOnlyA = compareDialog().querySelector('[data-compare-only="a"]')?.textContent.replace(/\s+/g, " ").trim() ?? "";
    const cmpOnlyB = compareDialog().querySelector('[data-compare-only="b"]')?.textContent.replace(/\s+/g, " ").trim() ?? "";
    const cmpDiffers = all("[data-compare-table]").map((s) => s.dataset.compareTable);
    const cmpColumns = all('[data-compare-table="products"] [data-compare-column]').map((r) => r.textContent.replace(/\s+/g, " ").trim());
    await stage("compare-script-ran", { cmpRan, cmpOnlyA, cmpOnlyB, cmpDiffers, cmpColumns });
    if (cmpDiffers.join() !== "products" || cmpColumns.length !== 1 || !cmpColumns[0].startsWith("extra")) {
      throw new Error(`after the script: ${JSON.stringify({ cmpDiffers, cmpColumns })}`);
    }
    if (/\b(orders|audit_log)\b/.test(cmpOnlyA) || !cmpOnlyA.includes("order_totals") || cmpOnlyB) throw new Error(`after the script, only in A: ${cmpOnlyA}; only in B: ${cmpOnlyB}`);
    // The other way, opened and not run: A is the target now, so the tab is A's and every
    // statement names A's database; B's extra column would be added to A.
    await click(compareDialog().querySelector('[data-compare-script="a"]'), "script to make A like B");
    await waitFor(() => !compareDialog(), "the compare closed for the second script", 20000);
    await waitFor(
      () => frontTab().title !== cmpTab && sqlTab()?.__editor?.getValue().startsWith("-- PuriCat structure compare"),
      "the second script in a query tab of its own",
      20000,
    );
    const cmpToastA = (await waitFor(() => withText("[data-sonner-toast]", "Opened a script in a query tab of Demo MySQL › puricat_e2e:"), "the second script's toast")).textContent.replace(/\s+/g, " ").trim();
    const cmpTabA = frontTab().title;
    const cmpTextA = sqlTab().__editor.getValue();
    const cmpDatabaseA = document.querySelector(`${panelSel} select[aria-label="Database"]`)?.value;
    const cmpUnrunA = !document.querySelector(`${panelSel} [data-sql-messages] li`);
    for (const piece of [
      "-- Target: Demo MySQL › puricat_e2e\n-- Source: Demo MySQL › puricat_e2e_cmp\n",
      "ALTER TABLE `puricat_e2e`.`products`",
      "ADD COLUMN `extra`",
      "-- View order_totals: only the target has it.",
    ]) {
      if (!cmpTextA.includes(piece)) throw new Error(`the second script has no ${JSON.stringify(piece)}:\n${cmpTextA}`);
    }
    const cmpWrongSide = cmpTextA.split("\n").filter((l) => !l.startsWith("--") && l.includes("puricat_e2e_cmp"));
    if (cmpDatabaseA !== "puricat_e2e" || !cmpUnrunA || cmpWrongSide.length) {
      throw new Error(`the second script's tab: ${JSON.stringify({ cmpTabA, cmpDatabaseA, cmpUnrunA, cmpWrongSide, cmpToastA })}`);
    }
    await stage("compare-script-a", { cmpToastA, cmpTabA, cmpDatabaseA, scriptLines: cmpTextA.split("\n").length });
    for (const title of [cmpTabA, cmpTab]) {
      await click(all('[role="tab"]').find((t) => t.title === title).querySelector("button"), `close the script tab ${title}`);
      await waitFor(() => !all('[role="tab"]').some((t) => t.title === title), `the script tab ${title} closed`);
    }
    await sqlOn(mysqlConnId, "DROP DATABASE puricat_e2e_cmp", "e2e-cmp-drop");
    log.push({ stage: "compare-done", compareCounts, differs, cmpCount, cmpDiffers });

    // Compare data with…: MySQL's customers against a copy in another database with a row
    // missing, one changed and one of its own. The script, run in its tab, leaves only that
    // one (its delete is a comment).
    const idRange = (await scratchSql("SELECT MIN(id), MAX(id), COUNT(*) FROM customers")).statements[0].results[0].rows[0].map(Number);
    await madeSql(
      "DROP TABLE IF EXISTS customers; CREATE TABLE customers LIKE puricat_e2e.customers; INSERT INTO customers SELECT * FROM puricat_e2e.customers; " +
        `DELETE FROM customers WHERE id = ${idRange[1]}; UPDATE customers SET city = 'เก่า' WHERE id = ${idRange[0]}; ` +
        `INSERT INTO customers (id, name) VALUES (${idRange[1] + 1000}, 'only there')`,
    );
    await tableMenu("Demo MySQL", "customers", "Compare data with…");
    const dataCmp = () => document.querySelector("[data-data-compare]");
    await setChoice(
      await waitFor(
        () => dataCmp()?.querySelector('[data-data-compare-database] option[value="puricat_e2e_made"]') && dataCmp().querySelector("[data-data-compare-database]"),
        "the databases to compare the rows with",
        20000,
      ),
      "puricat_e2e_made",
    );
    await waitFor(() => dataCmp().querySelector("[data-data-compare-table]")?.value === "customers", "the table of the same name chosen", 20000);
    await click(dataCmp().querySelector("[data-data-compare-run]"), "compare the rows");
    await waitFor(() => dataCmp()?.querySelector("[data-data-compare-counts]"), "the rows compared", 30000);
    const dataCounts = Object.fromEntries(
      all("[data-data-compare-count]").map((c) => [c.dataset.dataCompareCount, Number(c.querySelector("div").textContent.replace(/[^0-9]/g, ""))]),
    );
    const sampleOf = (kind) => all(`[data-data-compare-samples="${kind}"] code`).map((c) => c.textContent);
    const dataSamples = { onlyInSource: sampleOf("onlyInSource"), onlyInTarget: sampleOf("onlyInTarget"), different: sampleOf("different") };
    if (
      JSON.stringify(dataCounts) !== JSON.stringify({ same: idRange[2] - 2, onlyInSource: 1, onlyInTarget: 1, different: 1 }) ||
      JSON.stringify(dataSamples) !== JSON.stringify({ onlyInSource: [String(idRange[1])], onlyInTarget: [String(idRange[1] + 1000)], different: [String(idRange[0])] })
    ) {
      throw new Error(`the rows compared: ${JSON.stringify({ dataCounts, dataSamples })}`);
    }
    await stage("data-compare", { dataCounts, dataSamples });
    await click(dataCmp().querySelector("[data-data-compare-script]"), "open the sync script");
    await waitFor(() => !dataCmp(), "the comparison closed for its script");
    const dataScript = await waitFor(
      () => sqlTab()?.__editor?.getValue().startsWith("-- Make puricat_e2e_made.customers like puricat_e2e.customers") && sqlTab().__editor.getValue(),
      "the sync script in a query tab",
      20000,
    );
    const dataScriptDatabase = document.querySelector(`${panelSel} select[aria-label="Database"]`)?.value;
    if (dataScriptDatabase !== "puricat_e2e_made" || !dataScript.includes(`-- DELETE FROM \`customers\` WHERE \`id\` = ${idRange[1] + 1000};`)) {
      throw new Error(`the sync script (${dataScriptDatabase}): ${dataScript}`);
    }
    const dataScriptTab = frontTab().title;
    // The tab enables Run on its next render after the editor has the text: a click before
    // that lands on a disabled button and runs nothing (seen on 13 Dec 2026).
    await waitFor(() => sqlButton("Run") && !sqlButton("Run").disabled, "the Run button enabled");
    await click(sqlButton("Run"), "run the sync script");
    await sleep(600);
    await showMessages();
    await waitFor(() => sqlStatus() && sqlStatus().split(",").every((x) => x === "ok"), "the sync script ran", 30000);
    const dataAfter = await invoke("compare_data", {
      sourceId: mysqlConnId,
      from: { database: "puricat_e2e", schema: null, name: "customers" },
      targetId: mysqlConnId,
      to: { database: "puricat_e2e_made", schema: null, name: "customers" },
      job: "e2e-data-compare",
    });
    if (dataAfter.onlyInSource !== 0 || dataAfter.different !== 0 || dataAfter.onlyInTarget !== 1) throw new Error(`after the sync script: ${JSON.stringify(dataAfter)}`);
    await stage("data-compare-synced", { dataRan: sqlStatus(), dataAfter: { same: dataAfter.same, onlyInTarget: dataAfter.onlyInTarget } });
    await click(all('[role="tab"]').find((t) => t.title === dataScriptTab).querySelector("button"), "close the sync script's tab");
    await waitFor(() => !all('[role="tab"]').some((t) => t.title === dataScriptTab), "the sync script's tab closed");
    await madeSql("DROP TABLE customers");

    await click(all('[role="tab"]').find((t) => t.title === mysqlQueryTitle), "back to the MySQL query tab");
    await waitFor(() => frontTab()?.title === mysqlQueryTitle && sqlTab()?.__editor, "the MySQL query tab in front");
    log.push({ stage: "new-table-done", createdColumns });

    // 8d. SQL console: the statement at the cursor, and saved scripts
    const sqlEditor = () => sqlTab().__editor;
    const sqlTitle = () => document.querySelector(`${panelSel} [data-sql-title]`)?.textContent.trim();
    const sqlSummary = () => document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent.trim() ?? "";
    const sqlEdited = () => !!document.querySelector(`${panelSel} [data-sql-edited]`);
    const tabStrip = () => all('[role="tablist"] [role="tab"]');
    const tabNamed = (name) => tabStrip().find((x) => x.querySelector(".truncate")?.textContent.trim() === name);
    // The editor's lines are 21px: which of them the margin marks as the statement at the cursor.
    const markedLines = () =>
      all(`${panelSel} .sql-current-statement`)
        .map((e) => Math.round(parseFloat(e.parentElement.style.top) / 21) + 1)
        .sort((a, b) => a - b)
        .join(",");
    const cursorTo = (lineNumber, column) => sqlEditor().setPosition({ lineNumber, column });
    // A key pressed in the editor itself, so that its own key bindings are what answers.
    const editorKey = (init) =>
      sqlTab().querySelector("textarea, .native-edit-context").dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init }));
    const closed = (sel) => all(sel).every((el) => el.dataset.state === "closed");
    const newQueryTab = async (title) => {
      await rightClick(treeRow("Demo MySQL"));
      await click(await waitFor(() => menuItemWith("New query"), "new query menu"), "new query");
      await waitFor(() => sqlTitle() === title && sqlTab()?.__editor, `query tab ${title}`, 30000);
    };
    const scriptsOf = JSON.parse((await invoke("get_settings")).workspace).tabs.find((x) => x.kind === "sql").connectionId;
    const storedScripts = async () => (await invoke("list_scripts", { id: scriptsOf })).map((x) => ({ name: x.name, sql: x.sql }));

    // Three statements; the second has a comment above it and one after its semicolon.
    sqlEditor().setValue("SELECT 1 AS one;\n\n-- สอง\nSELECT 2 AS two; -- จบ\nSELECT 3\n  AS three");
    const marked = {};
    for (const [name, line, column] of [["first", 1, 4], ["emptyLineAbove", 2, 1], ["inside", 4, 10], ["afterSemicolon", 4, 24], ["lastLine", 6, 3]]) {
      cursorTo(line, column);
      await sleep(350); // the script is analysed a moment after it changes
      marked[name] = markedLines();
    }
    if (JSON.stringify(marked) !== JSON.stringify({ first: "1", emptyLineAbove: "4", inside: "4", afterSemicolon: "4", lastLine: "5,6" })) {
      throw new Error(`the margin marks the wrong statement: ${JSON.stringify(marked)}`);
    }
    // From the menu beside Run: only the statement the cursor is in runs.
    cursorTo(4, 24);
    document.querySelector(`${panelSel} [data-sql-run-menu]`).dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    const runMenu = (await waitFor(() => document.querySelector("[data-sql-run-current]"), "run menu")).parentElement.textContent.replace(/\s+/g, " ").trim();
    await click(document.querySelector("[data-sql-run-current]"), "run the statement at the cursor");
    await waitFor(() => gridCells().join() === "2", "the second statement only", 20000);
    const ranFromMenu = { summary: sqlSummary().replace(/ · .*/, ""), cells: gridCells().join(), column: document.querySelector(`${panelSel} [role="columnheader"] button`)?.textContent.trim() };
    // From the keyboard, with other text selected: ⇧⌘↵ still runs the statement at the cursor.
    sqlEditor().setSelection({ startLineNumber: 1, startColumn: 1, endLineNumber: 6, endColumn: 3 });
    editorKey({ key: "Enter", code: "Enter", keyCode: 13, metaKey: true, shiftKey: true });
    await waitFor(() => gridCells().join() === "3", "the third statement only", 20000);
    const ranFromKeyboard = { summary: sqlSummary().replace(/ · .*/, ""), cells: gridCells().join() };
    await showMessages();
    ranFromKeyboard.messages = messages().map((m) => m.text.slice(0, 40));
    // The comment after the second statement's semicolon is not sent with the third.
    if (ranFromKeyboard.messages.length !== 1 || !ranFromKeyboard.messages[0].startsWith("SELECT 3 AS three")) {
      throw new Error(`⇧⌘↵ ran something else: ${JSON.stringify(ranFromKeyboard)}`);
    }
    cursorTo(4, 10);
    await waitFor(() => markedLines() === "4", "the mark follows the cursor");
    await stage("sql-run-current", { marked, runMenu, ranFromMenu, ranFromKeyboard });

    // Named parameters: their values are asked for before the run and written in as literals;
    // the next run asks again with them filled in, and Cancel runs nothing.
    const paramsDialog = () => document.querySelector("[data-sql-params]");
    sqlEditor().setValue("SELECT order_no, status FROM puricat_e2e.orders WHERE status = :status AND id <= :upto ORDER BY id");
    await sleep(80);
    await click(sqlButton("Run"), "run with parameters");
    await waitFor(() => paramsDialog()?.querySelector('[data-param-value="status"]'), "the values asked for");
    const paramNames = all("[data-param]").map((r) => r.dataset.param).join(",");
    await type(paramsDialog().querySelector('[data-param-value="status"]'), "Pending");
    await type(paramsDialog().querySelector('[data-param-value="upto"]'), "10");
    const autoKinds = all("[data-param-kind]").map((el) => el.selectedOptions[0].textContent.trim()).join(" | ");
    await stage("sql-params-ask", { autoKinds });
    await click(paramsDialog().querySelector("[data-params-run]"), "run with these values");
    await waitFor(() => !paramsDialog() && gridCells()[1] === "Pending", "the pending orders", 20000);
    const paramRows = all(`${panelSel} [role="grid"] [role="row"]`).slice(1).map((r) => [...r.querySelectorAll('[role="gridcell"]')].map((c) => c.textContent.trim())[1]).join(",");
    await showMessages();
    const ranWith = messages()[0]?.text ?? "";
    await click(sqlButton("Run"), "run again");
    const remembered = (await waitFor(() => paramsDialog()?.querySelector('[data-param-value="status"]'), "the values asked for again")).value;
    await click(exact("[data-sql-params] button", "Cancel"), "cancel the run");
    await waitFor(() => !paramsDialog(), "the values dialog closed");
    await sleep(300);
    const paramsAfterCancel = messages()[0]?.text ?? "";
    await stage("sql-params", { paramNames, autoKinds, paramRows, ranWith, remembered, paramsAfterCancel });
    if (paramNames !== "status,upto" || !ranWith.includes("WHERE status = 'Pending' AND id <= 10")) throw new Error(`the parameters ran as ${ranWith}`);
    if (!/^Pending(,Pending)*$/.test(paramRows)) throw new Error(`the rows are ${paramRows}`);
    if (remembered !== "Pending" || paramsAfterCancel !== ranWith) throw new Error(`asked again with ${remembered}; after Cancel: ${paramsAfterCancel}`);

    // EXPLAIN: the plan of the statement at the cursor, a whole-table read marked; then the
    // statement run and measured.
    const planDialog = () => document.querySelector("[data-sql-plan]");
    sqlEditor().setValue("SELECT order_no FROM puricat_e2e.orders WHERE note = 'ส่งด่วน — โทรแจ้งก่อนส่ง'");
    await sleep(80);
    document.querySelector(`${panelSel} [data-sql-run-menu]`).dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    await click(await waitFor(() => document.querySelector("[data-sql-explain]"), "the explain item"), "explain the statement");
    const planText = (await waitFor(() => planDialog()?.querySelector("[data-plan-text]"), "the plan", 20000)).textContent;
    const scans = planDialog().querySelector("[data-plan-scans]")?.textContent.replace(/\s+/g, " ").trim() ?? "";
    await click(planDialog().querySelector("[data-plan-analyze]"), "run and measure");
    const measured = await waitFor(() => /actual/.test(planDialog()?.querySelector("[data-plan-text]")?.textContent ?? "") && planDialog().querySelector("[data-plan-text]").textContent, "the measured plan", 20000);
    await stage("sql-explain", { planText: planText.slice(0, 300), scans, measured: measured.slice(0, 300) });
    if (!scans.includes("Table scan on orders")) throw new Error(`no whole-table read marked: ${scans} / ${planText}`);
    await click(planDialog().querySelector("[data-plan-close]"), "close the plan");
    await waitFor(() => !planDialog(), "the plan closed");

    // A second query tab is saved under a name (⌘S asks for one) and becomes that script.
    const sqlTabsBefore = tabStrip().length;
    await newQueryTab("Query 2");
    const scriptName = "Orders by status ยอดตามสถานะ";
    const scriptText = "-- ยอดรวมต่อสถานะ\nSELECT status, COUNT(*) AS n\nFROM puricat_e2e.orders\nGROUP BY status ORDER BY status";
    const saveButton = () => document.querySelector(`${panelSel} [data-sql-save]`);
    const nothingToSave = saveButton().disabled;
    sqlEditor().setValue(scriptText);
    await waitFor(() => !saveButton().disabled, "save button enabled");
    editorKey({ key: "s", code: "KeyS", keyCode: 83, metaKey: true });
    const nameBox = await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-name] input"), "name of the new script");
    await type(nameBox, `  ${scriptName} `);
    await stage("sql-script-name", { nothingToSave });
    await click(document.querySelector("[data-script-create]"), "save the new script");
    await waitFor(() => sqlTitle() === scriptName && closed("[data-sql-scripts]"), "tab named after its script");
    const savedNew = {
      tab: frontTab().querySelector(".truncate").textContent.trim(),
      edited: sqlEdited(),
      saveDisabled: saveButton().disabled,
      stored: await storedScripts(),
      scriptId: typeof JSON.parse((await invoke("get_settings")).workspace).tabs.find((x) => x.title === scriptName)?.scriptId,
    };
    if (savedNew.stored.length !== 1 || savedNew.stored[0].name !== scriptName || savedNew.stored[0].sql !== scriptText || savedNew.edited || !savedNew.saveDisabled) {
      throw new Error(`the script was not saved as written: ${JSON.stringify(savedNew)}`);
    }

    // Changing the text marks the tab; closing it asks; ⌘S writes the change.
    sqlEditor().setValue(`${scriptText}\n-- แก้ครั้งที่ 1`);
    await waitFor(() => sqlEdited() && frontTab().querySelector('[role="img"]'), "edited marks");
    const editedMarks = { header: document.querySelector(`${panelSel} [data-sql-edited]`).textContent.trim(), tab: frontTab().querySelector('[role="img"]').getAttribute("aria-label") };
    await click(frontTab().querySelector("button"), "close the edited script");
    const closeDialog = await waitFor(() => document.querySelector("[data-close-dialog]"), "close dialog");
    const closeAsk = { text: closeDialog.textContent.replace(/\s+/g, " ").trim(), buttons: [...closeDialog.querySelectorAll("button")].map((b) => b.textContent.trim()) };
    await stage("sql-script-close", { editedMarks, closeAsk });
    await click(exact("[data-close-dialog] button", "Cancel"), "cancel closing");
    await waitFor(() => !document.querySelector("[data-close-dialog]") && sqlTitle() === scriptName && sqlEdited(), "the tab stayed, still edited");
    editorKey({ key: "s", code: "KeyS", keyCode: 83, metaKey: true });
    await waitFor(() => !sqlEdited(), "saved from the keyboard");
    const savedByKey = (await storedScripts())[0].sql.endsWith("-- แก้ครั้งที่ 1");

    // From a third, blank tab: the script is already open, so its tab comes to the front.
    await newQueryTab("Query 2");
    const scriptsToggle = () => document.querySelector(`${panelSel} [data-sql-scripts-toggle]`);
    const scriptRows = () => all("[data-sql-scripts][data-state=open] [data-script-row]");
    const openScripts = async () => {
      await click(scriptsToggle(), "saved scripts");
      return waitFor(() => scriptRows()[0], "saved scripts list");
    };
    const closeScripts = () =>
      waitFor(() => {
        document.querySelector("[data-sql-scripts][data-state=open]")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
        return closed("[data-sql-scripts]");
      }, "saved scripts closed");
    await openScripts();
    const listedElsewhere = scriptRows().map((r) => r.textContent.replace(/\s+/g, " ").trim());
    await click(scriptRows()[0].querySelector("button"), "open the script");
    await waitFor(() => sqlTitle() === scriptName && closed("[data-sql-scripts]"), "the tab that has the script");
    const reopened = { tabs: tabStrip().length - sqlTabsBefore, value: sqlEditor().getValue().endsWith("-- แก้ครั้งที่ 1") };

    // A name is used once per connection, whatever its case; then the script is renamed.
    await openScripts();
    const listedHere = scriptRows().map((r) => r.textContent.replace(/\s+/g, " ").trim());
    await click(exact("[data-sql-scripts][data-state=open] button", "Save as a new script…"), "save as");
    const copyBox = await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-name] input"), "name box");
    await waitFor(() => copyBox.value !== "", "a suggested name");
    const suggestedName = copyBox.value;
    await type(copyBox, scriptName.toUpperCase());
    await click(document.querySelector("[data-script-create]"), "save under a taken name");
    const taken = (await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-problem]"), "name taken")).textContent.trim();
    await stage("sql-scripts", { listedElsewhere, listedHere, suggestedName, taken });
    await click(exact("[data-sql-scripts][data-state=open] [data-script-name] button", "Cancel"), "cancel the name");
    await click(scriptRows()[0].querySelector('button[aria-label="Rename"]'), "rename");
    await type(await waitFor(() => document.querySelector('[data-sql-scripts][data-state=open] input[aria-label="Name of the script"]'), "rename box"), "Status totals");
    await click(exact("[data-sql-scripts][data-state=open] button", "Rename"), "confirm rename");
    await waitFor(() => sqlTitle() === "Status totals" && tabNamed("Status totals"), "the tab follows its script's name");
    await closeScripts();

    // Closing with changes: "Save" in the dialog writes them and closes the tab.
    sqlEditor().setValue(`${scriptText}\n-- แก้ครั้งที่ 2`);
    await waitFor(sqlEdited, "edited again");
    await click(frontTab().querySelector("button"), "close the edited script");
    await click(await waitFor(() => document.querySelector("[data-close-save]"), "save in the close dialog"), "save and close");
    await waitFor(() => !document.querySelector("[data-close-dialog]") && !tabNamed("Status totals") && sqlTitle() === "Query 2", "saved and closed");
    const savedOnClose = await storedScripts();

    // Into the blank tab in front: it becomes the script. Then two editors are open, and
    // each one's ⌘↵ must run its own text.
    await openScripts();
    await click(scriptRows()[0].querySelector("button"), "open the script here");
    await waitFor(() => sqlTitle() === "Status totals" && sqlEditor().getValue() === `${scriptText}\n-- แก้ครั้งที่ 2` && !sqlEdited(), "loaded into the blank tab");
    const loadedHere = { tabs: tabStrip().length - sqlTabsBefore, bound: typeof JSON.parse((await invoke("get_settings")).workspace).tabs.find((x) => x.title === "Status totals")?.scriptId };
    await click(tabNamed("Query 1"), "first query tab");
    await waitFor(() => sqlTitle() === "Query 1", "first query tab in front");
    sqlEditor().setValue("SELECT 11 AS own_tab");
    await sleep(80);
    editorKey({ key: "Enter", code: "Enter", keyCode: 13, metaKey: true });
    await waitFor(() => gridCells().join() === "11", "⌘↵ ran this tab's text", 20000);
    await click(tabNamed("Status totals"), "script tab");
    await waitFor(() => sqlTitle() === "Status totals", "script tab in front");
    const ownKeys = { first: "11", other: sqlSummary() };

    // Deleting asks in place; the tab keeps its text and is a plain query tab again.
    await openScripts();
    await click(scriptRows()[0].querySelector('button[aria-label="Delete"]'), "delete");
    const deleteAsk = (await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-deleting]"), "delete question")).textContent.replace(/\s+/g, " ").trim();
    await click(exact("[data-sql-scripts][data-state=open] [data-script-deleting] button", "Delete"), "confirm delete");
    await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-empty]"), "no script left");
    await closeScripts();
    const afterDelete = {
      stored: (await storedScripts()).length,
      text: sqlEditor().getValue() === `${scriptText}\n-- แก้ครั้งที่ 2`,
      bound: typeof JSON.parse((await invoke("get_settings")).workspace).tabs.find((x) => x.title === "Status totals")?.scriptId,
      canSaveAgain: !saveButton().disabled,
    };
    await click(frontTab().querySelector("button"), "close the plain tab");
    await waitFor(() => tabStrip().length === sqlTabsBefore && sqlTitle() === "Query 1", "back to the first query tab");
    log.push({ stage: "sql-scripts-more", savedNew, savedByKey, reopened, savedOnClose, loadedHere, ownKeys, deleteAsk, afterDelete });
    if (
      !savedByKey ||
      reopened.tabs !== 2 ||
      !reopened.value ||
      loadedHere.tabs !== 1 ||
      loadedHere.bound !== "number" ||
      savedOnClose.length !== 1 ||
      savedOnClose[0].name !== "Status totals" ||
      !savedOnClose[0].sql.endsWith("-- แก้ครั้งที่ 2") ||
      ownKeys.other !== "" ||
      afterDelete.stored !== 0 ||
      !afterDelete.text ||
      afterDelete.bound !== "undefined" ||
      !afterDelete.canSaveAgain
    ) {
      throw new Error(`saved scripts went wrong: ${JSON.stringify({ savedByKey, reopened, savedOnClose, loadedHere, ownKeys, afterDelete })}`);
    }

    // ---- Smart Paste from a file ------------------------------------------------------
    // The native Open dialog is replaced by the runner's list of files (PURICAT_E2E_PICK):
    // the CSV and the workbook exported just above, a Thai CSV that is not UTF-8, a CSV that
    // is too long, and then nothing, which is what cancelling the dialog gives.
    await click(treeRow("customers"), "mysql customers");
    await waitFor(() => editState() === "editable" && cellText(0, 1) === "สมชาย ใจดี", "customers tab");
    const customerRows = dataRows().length;
    // A file cannot say NULL: an empty cell comes back as the empty text in a text column, so
    // the rows whose city is NULL are the only ones the exported files would change.
    const nullCities = dataRows().filter((_, r) => cellText(r, 2) === "NULL").length;
    const openFile = async () => click(await waitFor(() => smart()?.querySelector("[data-smart-open-file]:not(:disabled)"), "open-file button"), "open a file");
    const fileBar = () => smart().querySelector("[data-smart-file]")?.textContent.replace(/\s+/g, " ").trim();
    const smartSource = () => document.querySelector("[data-smart-source]")?.textContent.trim() ?? "";
    const roundTrip = async (what) => {
      await click(smartButton("Preview"), `preview ${what}`);
      await waitFor(() => document.querySelector("[data-smart-preview]") && smartCounts().unchanged !== undefined, `${what}: preview`, 15000);
      const counts = smartCounts();
      if (counts.unchanged !== customerRows - nullCities || counts.update !== nullCities || counts.insert || counts.problems) {
        throw new Error(`${what}: an exported file should come back identical except for ${nullCities} NULL cities of ${customerRows} rows: ${JSON.stringify(counts)} ${JSON.stringify(smartRows().slice(0, 12))}`);
      }
      return counts;
    };
    await click(panelButton("Smart Paste…"), "open smart paste");
    await waitFor(smart, "smart paste dialog");

    await openFile();
    await waitFor(() => smartSource().includes("export.csv"), "the CSV read");
    const csv = {
      source: smartSource(),
      bar: fileBar(),
      separator: smart().querySelector("[data-smart-separator]").selectedOptions[0].textContent.trim(),
      headersDetected: all('[data-smart-paste] input[type="checkbox"]')[0].checked,
      mapping: all('[data-smart-paste] select[aria-label^="Table column"]').map((el) => el.value),
    };
    csv.counts = await roundTrip("the CSV");
    await stage("smart-file-csv", { customerRows, nullCities, csv });

    await openFile();
    await waitFor(() => smartSource().includes("export.xlsx"), "the workbook read");
    const workbook = { source: smartSource(), bar: fileBar(), mapping: all('[data-smart-paste] select[aria-label^="Table column"]').map((el) => el.value) };
    workbook.counts = await roundTrip("the workbook");
    await stage("smart-file-xlsx", { workbook });

    // Not UTF-8: refused with the reason, read once its encoding is named.
    await openFile();
    const notUtf8 = (await waitFor(() => smart().querySelector("[data-smart-file-error]"), "refusal of the encoding")).textContent.replace(/\s+/g, " ").trim();
    await choose(smart().querySelector("[data-smart-encoding]"), "windows-874");
    await waitFor(() => smartSource().includes("thai874.csv") && smart().textContent.includes("ทดสอบภาษาไทย"), "the Thai CSV read");
    const thai = { notUtf8, source: smartSource(), bar: fileBar() };
    await stage("smart-file-encoding", { thai });

    // More rows than one run takes: the first rows are previewed, and the whole file is
    // imported in batches. The runner's file holds 10,020 new customers (names and cities; the
    // server numbers them), one of them (line 4951) with a name longer than the column holds.
    await openFile();
    const large = (await waitFor(() => smart().querySelector("[data-smart-large]"), "the large-file notice", 30000)).textContent.replace(/\s+/g, " ").trim();
    const largeSource = smartSource();
    // The mapping's note says how a large file is written, not "in one transaction".
    if (!withText("[data-smart-paste] p", "1,000 rows per transaction") || withText("[data-smart-paste] p", "statements in one transaction")) throw new Error("the note under the columns does not say a large file goes in batches");
    // A cancelled dialog changes nothing.
    await openFile();
    await sleep(400);
    const afterCancel = !!smart().querySelector("[data-smart-large]");
    // The runner's list is used up: a request must come back as cancelled, at once. A native
    // dialog would leave it unanswered (and open on the screen for the rest of the run).
    const pastTheList = await Promise.race([invoke("pick_table_file"), sleep(3000).then(() => "no answer")]);
    if (pastTheList !== null) throw new Error(`a file request past the runner's list was not a cancelled dialog: ${JSON.stringify(pastTheList)}`);
    await click(exact('[data-smart-paste] [role="radio"]', "Insert"), "insert mode");
    await click(smartButton("Preview"), "preview the first rows");
    await waitFor(() => document.querySelector("[data-smart-preview]") && smartCounts().insert !== undefined, "the first rows previewed", 30000);
    const largePreview = smartCounts();
    const importBefore = smart().querySelector("[data-smart-import]").textContent.trim();
    await click(exact('[data-smart-large] [role="radio"]', "Leave it out and go on"), "skip rows that cannot be written");
    await click(smart().querySelector("[data-smart-import]"), "import the whole file");
    await waitFor(() => smart().querySelector("[data-smart-import-progress]"), "the import under way");
    await waitFor(() => smart().querySelector('[data-smart-import-report="done"]'), "the import to finish", 180000);
    const imported = Object.fromEntries(all("[data-smart-import-count]").map((e) => [e.dataset.smartImportCount, e.querySelector("b").textContent]));
    const notWritten = all("[data-smart-failed]").map((r) => r.textContent.replace(/\s+/g, " ").trim());
    const importDone = smart().querySelector('[data-smart-import-report="done"] p').textContent.trim();
    const bigMysql = (await invoke("list_connections")).find((c) => c.name === "Demo MySQL").id;
    const bigSql = async (sql, tab) => {
      const outcome = await invoke("run_sql", { id: bigMysql, tab, database: "puricat_e2e", sql, options: { maxRows: 10, changeLimit: null } });
      await invoke("close_console", { tab });
      return outcome.statements[0];
    };
    const onServer = (await bigSql("SELECT COUNT(*), MIN(name), (SELECT COUNT(*) FROM customers WHERE LENGTH(name) > 120) FROM customers WHERE name LIKE 'Big %'", "e2e-big-count")).results[0].rows[0].join(" ");
    await stage("smart-file-large", { large, largeSource, afterCancel, largePreview, importBefore, imported, notWritten, importDone, onServer });
    if (!afterCancel) throw new Error("a cancelled Open dialog dropped the large file");
    if (largePreview.insert !== 9998 || largePreview.problems !== 1) throw new Error(`the first rows previewed as ${JSON.stringify(largePreview)}`);
    if (imported.inserted !== "10,019" || imported.failed !== "1" || notWritten.length !== 1 || !notWritten[0].startsWith("4951")) {
      throw new Error(`the import reports ${JSON.stringify(imported)} / ${notWritten}`);
    }
    if (onServer !== "10019 Big 1 0") throw new Error(`the server has ${onServer}`);
    // Closing reads the table again; then the rows go, for the stages after this one.
    await click(smart().querySelector("[data-smart-import-close]"), "close the import report");
    await waitFor(() => !smart(), "smart paste closed after the import");
    await bigSql("DELETE FROM customers WHERE name LIKE 'Big %'", "e2e-big-delete");
    await bigSql("ALTER TABLE customers AUTO_INCREMENT = 1", "e2e-big-reset");
    await click(panelButton("Refresh (⌘R)"), "read customers again");
    await waitFor(() => dataRows().length === customerRows && cellText(0, 1) === "สมชาย ใจดี", "customers as they were", 20000);
    log.push({ stage: "smart-file-large-done", imported, onServer });

    // 9. PostgreSQL: the server refuses a bad number (the edit stays staged), then a valid save
    await click(all('[role="tab"]').find((x) => x.textContent.includes("Demo Postgr")), "postgres tab");
    await waitFor(() => cellText(0, 1) === "SO-10001" && editState() === "editable", "postgres orders tab");
    mouse(cellAt(0, 5), "dblclick");
    await typeInEditor("abc");
    await click(panelButton("Save"), "save invalid");
    const pgError = await waitFor(() => document.querySelector(`${panelSel} [data-save-error]`), "postgres rejects bad number");
    const pgRefused = pgError.textContent.trim();
    mouse(cellAt(0, 5), "dblclick");
    await typeInEditor("200.50");
    mouse(cellAt(0, 4), "dblclick");
    await typeInEditor("Completed");
    await click(panelButton("Save"), "save valid");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`) && cellText(0, 5) === "200.50", "postgres saved", 15000);
    log.push({ stage: "pg-edited", refused: pgRefused, saved: [cellText(0, 4), cellText(0, 5)] });

    // ---- AI panel: detection and a chat, through stand-in CLIs (e2e/fixtures/bin) ---------
    // No account and no network are involved: the stand-ins print the stream the real CLIs print.
    await click(document.querySelector('button[aria-label="Toggle AI panel"]'), "ai toggle");
    const aiCard = () => all("aside").at(-1);
    const agentStatus = () => aiCard()?.querySelector("[data-agent-status]")?.textContent.replace(/\s+/g, " ").trim() ?? "";
    await waitFor(() => /Signed in|Not installed|Not signed in/.test(agentStatus()), "claude detection", 30000);
    const claude = agentStatus();
    const modelSelect = () => aiCard().querySelector("[data-agent-model]");
    const setValue = async (el, value) => {
      const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLSelectElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(el, value);
      el.dispatchEvent(new Event(el instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
      await sleep(60);
    };
    await waitFor(() => modelSelect()?.options.length >= 6, "claude models", 20000);
    const claudeModels = [...modelSelect().options].map((o) => o.textContent);

    // the context follows the tab in front (the PostgreSQL orders table) and is shown before it is sent
    const contextLabel = aiCard().querySelector("[data-agent-context]").textContent.trim();
    await click(aiCard().querySelector("[data-agent-context]"), "context");
    const contextPreview = (await waitFor(() => document.querySelector("[data-agent-context-preview]"), "context preview", 20000)).textContent;
    if (!contextPreview.includes("Engine: PostgreSQL") || !/\nTable orders\b/.test(contextPreview) || /127\.0\.0\.1|__PG_USER__@/.test(contextPreview)) {
      throw new Error(`unexpected agent context: ${contextPreview.slice(0, 600)}`);
    }
    await waitFor(() => {
      const preview = document.querySelector("[data-agent-context-preview]");
      preview?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      return !preview || preview.closest("[data-state]")?.dataset.state === "closed";
    }, "context closed");

    const lastAnswer = () => all('aside [data-agent-turn="assistant"]').at(-1);
    const ask = async (text) => {
      const answers = all('aside [data-agent-turn="assistant"]').length;
      await setValue(aiCard().querySelector("[data-agent-input]"), text);
      await click(aiCard().querySelector('button[aria-label="Send"]'), "send");
      // The answer's turn appears a moment after Send. Until it does, the "last answer" is
      // still the one before, already done: what is read next must be this question's.
      await waitFor(() => all('aside [data-agent-turn="assistant"]').length > answers, "the answer to appear", 20000);
    };
    const answered = (status, what) => waitFor(() => lastAnswer()?.dataset.status === status, what, 20000);
    const flat = (el) => el.textContent.replace(/\s+/g, " ").trim();

    await ask("นับจำนวน orders ให้หน่อย");
    await answered("done", "agent answer");
    const answer = {
      text: flat(lastAnswer()),
      code: lastAnswer().querySelector("[data-agent-code] pre")?.textContent,
      bold: lastAnswer().querySelector("strong")?.textContent,
      inlineCode: lastAnswer().querySelector("p code")?.textContent,
      question: flat(aiCard().querySelector('[data-agent-turn="user"]')),
    };
    if (answer.code !== "SELECT COUNT(*) AS orders\nFROM orders;" || answer.bold !== "อ่านอย่างเดียว") throw new Error(`answer rendered wrongly: ${JSON.stringify(answer)}`);
    await stage("agent-chat", { claude, claudeModels, contextLabel, contextPreview: contextPreview.slice(0, 500), answer });

    // ---- database tools: the AI looks things up itself, and changes need approval --------
    // The stand-in is a real MCP client: it starts the app's own bridge and calls the tools.
    const accessButton = () => aiCard().querySelector("[data-agent-access]");
    let accessShown = false;
    const setAccess = async (level) => {
      await click(accessButton(), "access");
      await click(await waitFor(() => document.querySelector(`[data-agent-access-option="${level}"]`), "access options"), `access ${level}`);
      if (level === "data" && !accessShown) {
        accessShown = true;
        await waitFor(() => document.querySelector('[data-agent-access-option="data"]')?.getAttribute("aria-checked") === "true", "access chosen");
        const options = all("[data-agent-access-option]").map((o) => `${o.getAttribute("aria-checked") === "true" ? "●" : "○"} ${flat(o)}`);
        if (options.length !== 3 || !options[2].startsWith("● Structure and rows")) throw new Error(`unexpected access options: ${options}`);
        await stage("agent-access", { options, button: flat(accessButton()) });
      }
      await waitFor(() => {
        const option = document.querySelector("[data-agent-access-option]");
        option?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
        return !option || option.closest("[data-state]")?.dataset.state === "closed";
      }, "access closed");
      await waitFor(() => accessButton().dataset.agentAccess === level, `access is ${level}`);
    };
    const accessDefault = accessButton().dataset.agentAccess;
    if (accessDefault !== "none") throw new Error(`database tools are on by default: ${accessDefault}`);
    await setAccess("data");

    const pgId = (await invoke("list_connections")).find((c) => c.engine === "postgres").id;
    const readOne = async (sql) => {
      const outcome = await invoke("run_sql", { id: pgId, tab: "e2e-check", database: "puricat_e2e", sql, options: { maxRows: 10, changeLimit: null } });
      return outcome.statements[0].results[0].rows[0][0];
    };
    const firstTotal = () => readOne("SELECT total_amount FROM shop.orders WHERE id = 1").then(Number);
    const orderCount = () => readOne("SELECT COUNT(*) FROM shop.orders").then(Number);
    const lastProposal = () => all("aside [data-agent-proposal]").at(-1);
    const proposalIs = (state, what) => waitFor(() => lastProposal()?.dataset.state === state, what, 20000);

    const totalBefore = await firstTotal();
    await ask("ดูตาราง orders แล้วเสนอแก้ยอดของรายการแรกให้หน่อย");
    await answered("done", "answer with tools");
    const steps = [...lastAnswer().querySelectorAll("[data-agent-step]")].map((s) => `${s.dataset.agentStep}:${s.dataset.status}`);
    if (steps.join() !== "list_tables:ok,describe_table:ok,run_select:ok,run_select:error") throw new Error(`unexpected tool steps: ${steps}`);
    // every step opens to show exactly what the AI was given
    await click(lastAnswer().querySelector('[data-agent-step="run_select"][data-status="ok"] button'), "open query step");
    const rowsGiven = (await waitFor(() => lastAnswer().querySelector("[data-agent-step-output]"), "step output")).textContent;
    if (!/^4 rows\. /.test(rowsGiven) || !rowsGiven.includes("Completed | ")) throw new Error(`unexpected query output: ${rowsGiven}`);
    await click(lastAnswer().querySelector('[data-agent-step="run_select"][data-status="error"] button'), "open refused step");
    const refusal = (await waitFor(() => lastAnswer().querySelector('[data-agent-step="run_select"][data-status="error"] [data-agent-step-output]'), "refusal")).textContent;
    await proposalIs("pending", "a proposal that waits");
    const proposed = { sql: lastProposal().querySelector("pre").textContent, card: flat(lastProposal()), answer: flat(lastAnswer()).slice(-90) };
    if ((await firstTotal()) !== totalBefore) throw new Error("the proposal ran before it was approved");
    await stage("agent-tools", { accessDefault, steps, rowsGiven: rowsGiven.slice(0, 160), refusal, proposed });

    // approving is a second, deliberate step: the whole SQL and where it runs
    await click(withText("aside [data-agent-proposal] button", "Review and run"), "review");
    const reviewDialog = flat(await waitFor(() => document.querySelector("[data-agent-review]"), "review dialog"));
    await stage("agent-review", { reviewDialog });
    await click(exact("[data-agent-review] button", "Approve and run"), "approve");
    await proposalIs("done", "proposal run");
    const approved = { card: flat(lastProposal().querySelector("[data-agent-outcome]")), total: await firstTotal() };
    if (Math.abs(approved.total - totalBefore - 1) > 0.001) throw new Error(`approval did not change the row as proposed: ${totalBefore} -> ${approved.total}`);

    // a proposal that touches more rows than the connection's limit is rolled back, and can be left
    await ask("ลบคำสั่งซื้อทั้งหมดเลย");
    await answered("done", "second answer with tools");
    await proposalIs("pending", "delete proposal");
    const warned = flat(lastProposal());
    await click(withText("aside [data-agent-proposal][data-state=pending] button", "Review and run"), "review delete");
    await click(exact("[data-agent-review] button", "Approve and run"), "approve delete");
    await proposalIs("blocked", "delete held back");
    const held = { card: flat(lastProposal().querySelector("[data-agent-outcome]")), orders: await orderCount() };
    if (held.orders !== 1250) throw new Error(`the row limit did not hold: ${held.orders} orders left`);
    await stage("agent-held", { warned: warned.slice(0, 200), held });
    await click(exact("aside [data-agent-proposal][data-state=blocked] button", "Don't run it"), "leave it");
    await proposalIs("rejected", "delete not run");

    // what the limit held back runs after a third, separate confirmation that shows all of it:
    // the held statement and the one after it. The statement that ran before is not run again.
    const secondTotal = () => readOne("SELECT total_amount FROM shop.orders WHERE id = 2").then(Number);
    const thirdTotal = () => readOne("SELECT total_amount FROM shop.orders WHERE id = 3").then(Number);
    const secondBefore = await secondTotal();
    const thirdBefore = await thirdTotal();
    await ask("แก้หลายแถวพร้อมกัน");
    await answered("done", "answer with a wide update");
    await proposalIs("pending", "wide proposal");
    await click(withText("aside [data-agent-proposal][data-state=pending] button", "Review and run"), "review wide");
    await click(exact("[data-agent-review] button", "Approve and run"), "approve wide");
    await proposalIs("blocked", "wide update held back");
    const partly = { card: flat(lastProposal().querySelector("[data-agent-outcome]")), total: await secondTotal(), third: await thirdTotal() };
    if (Math.abs(partly.total - secondBefore - 1) > 0.001) throw new Error(`the statement before the limit did not run once: ${secondBefore} -> ${partly.total}`);
    if (partly.third !== thirdBefore) throw new Error(`a statement after the held one ran: ${thirdBefore} -> ${partly.third}`);
    await click(withText("aside [data-agent-proposal][data-state=blocked] button", "Run without the limit"), "lift");
    const liftButton = await waitFor(() => exact("[data-agent-review] button", "Run anyway"), "lift dialog");
    const liftDialog = flat(document.querySelector("[data-agent-review]"));
    const liftSql = document.querySelector("[data-agent-review] pre").textContent;
    // the dialog shows exactly what will run, and says that the statement after it runs too
    if (liftSql !== "UPDATE shop.orders SET meta = meta WHERE id <= 20;\nUPDATE shop.orders SET total_amount = total_amount + 1 WHERE id = 3" || !document.querySelector("[data-agent-lift-rest]")) {
      throw new Error(`the confirmation does not show everything that will run: ${liftDialog}`);
    }
    await stage("agent-lift", { partly, liftDialog });
    await click(liftButton, "run anyway");
    await proposalIs("done", "wide update run");
    const lifted = { card: flat(lastProposal().querySelector("[data-agent-outcome]")), total: await secondTotal(), third: await thirdTotal() };
    const outcomes = all("aside [data-agent-proposal]").at(-1).querySelectorAll("[data-agent-outcome] > li").length;
    if (lifted.total !== partly.total || Math.abs(lifted.third - thirdBefore - 1) > 0.001 || outcomes !== 3 || !lifted.card.includes("20 rows affected")) {
      throw new Error(`running what was held back went wrong: ${JSON.stringify(lifted)}`);
    }

    // MySQL, at the "Structure" level: the AI can look at tables but there is no query tool,
    // and an approved proposal runs on that connection
    const mysqlId = (await invoke("list_connections")).find((c) => c.engine === "mysql").id;
    const mysqlTotal = async () => {
      const outcome = await invoke("run_sql", { id: mysqlId, tab: "e2e-check-mysql", database: "puricat_e2e", sql: "SELECT total_amount FROM orders WHERE id = 1", options: { maxRows: 10, changeLimit: null } });
      return Number(outcome.statements[0].results[0].rows[0][0]);
    };
    const contextButton = () => aiCard().querySelector("[data-agent-context]").textContent.trim();
    await click(all('[role="tablist"] [role="tab"]').find((x) => x.textContent.includes("customers") && x.textContent.includes("Demo MySQL")), "mysql tab");
    await waitFor(() => contextButton().startsWith("Demo MySQL"), "mysql context");
    await setAccess("schema");
    const mysqlBefore = await mysqlTotal();
    await ask("ดูโครงสร้างแล้วเสนอแก้ยอดของรายการแรก");
    await answered("done", "answer on mysql");
    const mysqlSteps = [...lastAnswer().querySelectorAll("[data-agent-step]")].map((s) => `${s.dataset.agentStep}:${s.dataset.status}`);
    // no query step: at this level the reading tool is not offered at all
    if (mysqlSteps.join() !== "list_tables:ok,describe_table:ok") throw new Error(`unexpected tool steps on mysql: ${mysqlSteps}`);
    await click(lastAnswer().querySelector('[data-agent-step="describe_table"] button'), "open structure step");
    const structureGiven = (await waitFor(() => lastAnswer().querySelector("[data-agent-step-output]"), "structure output")).textContent;
    if (!/^orders\b/.test(structureGiven) || !structureGiven.includes("total_amount decimal(14,2) NOT NULL")) throw new Error(`unexpected structure: ${structureGiven}`);
    await proposalIs("pending", "mysql proposal");
    await click(withText("aside [data-agent-proposal][data-state=pending] button", "Review and run"), "review mysql");
    const mysqlReview = flat(await waitFor(() => document.querySelector("[data-agent-review]"), "mysql review"));
    if (!mysqlReview.includes("Runs onDemo MySQL")) throw new Error(`the review names the wrong connection: ${mysqlReview}`);
    await click(exact("[data-agent-review] button", "Approve and run"), "approve mysql");
    await proposalIs("done", "mysql proposal run");
    const mysqlAfter = await mysqlTotal();
    if (Math.abs(mysqlAfter - mysqlBefore - 1) > 0.001) throw new Error(`the MySQL proposal did not change the row as proposed: ${mysqlBefore} -> ${mysqlAfter}`);
    await invoke("close_console", { tab: "e2e-check-mysql" });
    await stage("agent-mysql", { context: contextButton(), mysqlSteps, structureGiven: structureGiven.slice(0, 200), mysqlReview: mysqlReview.slice(0, 160), total: [mysqlBefore, mysqlAfter] });
    await click(all('[role="tablist"] [role="tab"]').find((x) => x.textContent.includes("orders") && x.textContent.includes("Demo Postgr")), "back to postgres");
    await waitFor(() => contextButton().startsWith("Demo PostgreSQL"), "postgres context");
    await setAccess("data");

    // rejecting runs nothing
    await ask("เสนอแก้ยอดอีกครั้ง");
    await answered("done", "third answer with tools");
    await proposalIs("pending", "third proposal");
    await click(exact("aside [data-agent-proposal][data-state=pending] button", "Reject"), "reject");
    await proposalIs("rejected", "rejected");
    const rejected = { badge: flat(lastProposal().querySelector("[data-agent-proposal-state]")), total: await firstTotal(), orders: await orderCount() };
    if (rejected.total !== approved.total || rejected.orders !== 1250) throw new Error(`a rejected proposal changed data: ${JSON.stringify(rejected)}`);
    await invoke("close_console", { tab: "e2e-check" });

    // everything the AI read or proposed, and what was decided, is in the activity log
    await click(aiCard().querySelector('button[aria-label="AI activity log"]'), "activity log");
    await waitFor(() => document.querySelector("[data-agent-log-entry]"), "log entries", 20000);
    const logged = all("[data-agent-log-entry]").map((e) => e.dataset.agentLogEntry).reverse();
    for (const event of ["read", "read_failed", "proposed", "approved", "executed", "blocked", "rejected"]) {
      if (!logged.includes(event)) throw new Error(`the activity log has no "${event}" entry: ${logged}`);
    }
    await stage("agent-log", { logged, approved, lifted, rejected });
    await click(document.querySelector('[data-agent-log] button[aria-label="Close"]'), "close log");
    await waitFor(() => {
      const dialogEl = document.querySelector("[data-agent-log]");
      return !dialogEl || dialogEl.dataset.state === "closed";
    }, "log closed");
    await setAccess("none");

    // SQL from an answer opens in a new query tab on that connection; it is not run
    const tabsBefore = all('[role="tablist"] [role="tab"]').length;
    await click(withText("aside [data-agent-code] button", "Open in query tab"), "open in query tab");
    await waitFor(() => all('[role="tablist"] [role="tab"]').length === tabsBefore + 1 && sqlTab()?.__editor?.getValue() === answer.code, "sql opened in a tab", 30000);
    const opened = { tab: flat(document.querySelector('[role="tablist"] [role="tab"][aria-selected="true"]')), ran: !!document.querySelector(`${panelSel} [data-sql-summary]`) };
    if (opened.ran) throw new Error("SQL from the agent ran without being asked to");

    // a model the CLI rejects: its own words are shown, and the question can be asked again
    await setValue(modelSelect(), "\u0000custom");
    const modelInput = await waitFor(() => aiCard().querySelector("[data-agent-model-input]"), "model input");
    await type(modelInput, "broken");
    modelInput.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    await waitFor(() => modelSelect()?.value === "broken", "custom model chosen");
    await ask("แล้วแยกตามสถานะล่ะ");
    await answered("error", "agent error");
    const modelRefused = flat(lastAnswer().querySelector('[role="alert"]'));
    await setValue(modelSelect(), "haiku");
    await click(withText("aside button", "Try again"), "retry");
    await answered("done", "retried answer");
    const retried = flat(lastAnswer()).slice(0, 60);

    // Stop ends a turn that is still streaming, and keeps what had arrived
    await ask("take your time");
    await waitFor(() => lastAnswer()?.dataset.status === "streaming" && lastAnswer().textContent.includes("Let me think"), "streaming answer", 20000);
    await click(aiCard().querySelector('button[aria-label="Stop"]'), "stop agent");
    await answered("stopped", "agent stopped");
    const stopped = flat(lastAnswer());

    // Codex: its model catalogue; the CLI's default is refused by the service, a listed model answers
    await click(exact('aside [role="radio"]', "Codex"), "codex");
    await waitFor(() => /codex-cli/.test(agentStatus()), "codex detection", 30000);
    const codex = agentStatus();
    await waitFor(() => [...(modelSelect()?.options ?? [])].some((o) => o.value === "stand-in-large"), "codex models", 20000);
    const codexModels = [...modelSelect().options].map((o) => o.textContent);
    await ask("what is in orders?");
    await answered("error", "codex refusal");
    const codexRefused = flat(lastAnswer().querySelector('[role="alert"]'));
    await setValue(modelSelect(), "stand-in-large");
    await click(withText("aside button", "Try again"), "retry codex");
    await answered("done", "codex answer");
    const codexAnswer = flat(lastAnswer());
    await stage("agent-codex", { codex, codexModels, codexRefused, codexAnswer, opened, modelRefused, retried, stopped });

    // ---- the Claude Code link (ADR 0033): a session outside PuriCat reads what is shared ----
    // The stand-in for Claude Code is this build's own `--mcp` mode, started by the backend
    // in a folder of the test's data directory and given a scripted MCP session.
    const linkDialog = () => document.querySelector("[data-link-dialog]");
    const linkRow = (name) => document.querySelector(`[data-link-connection="${name}"]`);
    const linkLevel = (name, label) => [...(linkRow(name)?.querySelectorAll('[role="radio"]') ?? [])].find((b) => b.textContent.trim() === label);
    const linkClient = async (calls) => {
      const lines = [
        { jsonrpc: "2.0", id: 0, method: "initialize", params: { protocolVersion: "2025-11-25", capabilities: {}, clientInfo: { name: "claude-code", version: "e2e" } } },
        { jsonrpc: "2.0", method: "notifications/initialized" },
        ...calls.map(([name, args], i) => ({ jsonrpc: "2.0", id: i + 1, method: "tools/call", params: { name, arguments: args } })),
      ];
      const out = await invoke("e2e_link_client", { folder: "shop-site", input: lines.map((l) => JSON.stringify(l)).join("\n") + "\n" });
      const replies = out.trim().split("\n").map((l) => JSON.parse(l));
      if (replies.length !== calls.length + 1) throw new Error(`the stand-in client got ${replies.length} replies: ${out.slice(0, 300)}`);
      return replies.slice(1).map((r) => ({ error: !!(r.error || r.result?.isError), text: r.result?.content?.[0]?.text ?? r.error?.message ?? "" }));
    };
    const linkSwitch = () => linkDialog().querySelector('[data-link-switch] button[role="switch"]');
    const linkState = () => linkDialog()?.querySelector("[data-link-state]")?.textContent ?? "";
    // A Production-labelled connection for the panel: the one of the SQL stages is gone by now.
    const linkProdTest = await create({ name: "Link Production", host: "127.0.0.1", user: "__MYSQL_USER__", environment: "Production" });
    if (!linkProdTest.startsWith("Connected to MySQL")) throw new Error(`the Production connection did not test: ${linkProdTest}`);
    await save();
    await waitFor(() => treeRow("Link Production"), "the Production connection listed");
    await click(await waitFor(() => document.querySelector("[data-link-open] button"), "the link button"), "open the link panel");
    await waitFor(() => linkDialog()?.querySelector("[data-link-command]")?.textContent.includes("--mcp"), "the link panel");
    const linkCommand = linkDialog().querySelector("[data-link-command]").textContent.trim();
    // A development build names its own socket, so the installed app's is never touched.
    if (!linkCommand.startsWith("claude mcp add puricat -- ") || !linkCommand.endsWith("/link/mcp.sock")) throw new Error(`the setup command reads: ${linkCommand}`);
    // Off at first: the tools answer, and say that PuriCat cannot be reached.
    const offAnswer = (await linkClient([["list_connections", {}]]))[0];
    if (!offAnswer.error || !offAnswer.text.startsWith("PuriCat is not open")) throw new Error(`with the link off: ${JSON.stringify(offAnswer)}`);
    if (!linkState().includes("Off")) throw new Error(`the link starts as: ${linkState()}`);
    await click(linkSwitch(), "turn the link on");
    await waitFor(() => linkState().includes("On"), "the link on");
    // Rows of a Production connection cannot be shared; Staging can.
    const prodRows = await waitFor(() => linkLevel("Link Production", "Structure and rows"), "the Production connection in the panel");
    if (!prodRows.disabled) throw new Error("rows of a Production connection can be shared");
    // The backend refuses it as well, whatever the window shows.
    const linkProdId = (await invoke("list_connections")).find((c) => c.name === "Link Production").id;
    const prodRefusal = await invoke("link_set_share", { connectionId: linkProdId, level: "rows" }).then(
      () => "accepted",
      (e) => (typeof e === "string" ? e : JSON.stringify(e)),
    );
    if (!prodRefusal.includes("Rows of a Production connection are not shared")) throw new Error(`rows on Production: ${prodRefusal}`);
    await click(linkLevel("Demo PostgreSQL", "Structure and rows"), "share Demo PostgreSQL with rows");
    await waitFor(() => linkRow("Demo PostgreSQL")?.dataset.linkLevel === "rows" && linkDialog().querySelector("[data-link-rows-warning]"), "Demo PostgreSQL shared with rows");
    // Sharing a connection reaches none of its databases until one is ticked.
    const pgDatabases = () => linkRow("Demo PostgreSQL")?.querySelector('[data-link-databases="Demo PostgreSQL"]');
    await waitFor(() => pgDatabases()?.querySelector("[data-link-no-database]"), "no database ticked yet");
    const e2eDatabase = await waitFor(() => pgDatabases().querySelector('[data-link-database="puricat_e2e"] input'), "the puricat_e2e database in the list");
    await click(e2eDatabase, "tick puricat_e2e");
    await waitFor(() => pgDatabases().querySelector('[data-link-database="puricat_e2e"]')?.dataset.checked === "true" && !pgDatabases().querySelector("[data-link-no-database]"), "puricat_e2e ticked");
    const tickedDatabases = all('[data-link-databases="Demo PostgreSQL"] [data-link-database][data-checked="true"]').map((d) => d.dataset.linkDatabase);
    if (tickedDatabases.join() !== "puricat_e2e") throw new Error(`ticked: ${tickedDatabases}`);
    const linkLevels = all("[data-link-connection]").map((r) => `${r.dataset.linkConnection}=${r.dataset.linkLevel}`);
    await stage("link-panel", { linkCommand: linkCommand.replace(/\/\S+\/data\//g, "…/data/"), offAnswer: offAnswer.text, prodRowsDisabled: prodRows.disabled, prodRefusal, linkLevels, tickedDatabases });

    // The first call from a folder asks the person, and is refused until they answer.
    const folderAsked = (await linkClient([["list_connections", {}]]))[0];
    if (!folderAsked.error || !folderAsked.text.includes("is asking the person")) throw new Error(`a new folder was not asked about: ${JSON.stringify(folderAsked)}`);
    const consent = await waitFor(() => document.querySelector('[data-link-consent][data-state="open"]'), "the folder question");
    const consentFolder = consent.querySelector("[data-link-consent-folder]").textContent.trim();
    if (!consentFolder.endsWith("/shop-site")) throw new Error(`the question names ${consentFolder}`);
    // Any program can ask: a stray Enter must not allow.
    const consentFocus = await waitFor(() => consent.contains(document.activeElement) && document.activeElement.textContent.trim(), "focus in the folder question");
    if (consentFocus !== "Not now") throw new Error(`the folder question starts on "${consentFocus}"`);
    await stage("link-consent", { asked: folderAsked.text.replace(/\(\/\S+\)/, "(…)"), consentFolder: consentFolder.split("/").pop(), consentFocus });
    await click(consent.querySelector("[data-link-allow]"), "allow the folder");
    await waitFor(() => !document.querySelector('[data-link-consent][data-state="open"]'), "the question answered");
    await waitFor(() => linkDialog().querySelector('[data-link-folder-state="allowed"]'), "the folder allowed");

    // Now the session reads what is shared, and only that.
    const pgTarget = { connection: "Demo PostgreSQL", database: "puricat_e2e" };
    const linkAnswers = await linkClient([
      ["list_connections", {}],
      ["list_tables", { ...pgTarget, schema: "shop" }],
      ["run_select", { ...pgTarget, sql: "SELECT order_no FROM shop.orders ORDER BY id LIMIT 2" }],
      ["run_select", { ...pgTarget, sql: "DELETE FROM shop.orders" }],
      ["run_select", { connection: "Demo MySQL", database: "puricat_e2e", sql: "SELECT 1" }],
      ["drop_everything", {}],
      ["list_databases", { connection: "Demo PostgreSQL" }],
      ["list_tables", { connection: "Demo PostgreSQL", database: "postgres" }],
    ]);
    const expectAnswer = (i, error, part) => {
      const a = linkAnswers[i];
      if (a.error !== error || !a.text.includes(part)) throw new Error(`link answer ${i}: ${JSON.stringify(a)}`);
    };
    expectAnswer(0, false, '"Demo PostgreSQL": PostgreSQL, Staging, structure and rows');
    if (linkAnswers[0].text.includes("127.0.0.1") || linkAnswers[0].text.includes("Demo MySQL")) throw new Error(`the list gives away too much: ${linkAnswers[0].text}`);
    expectAnswer(1, false, "orders (table)");
    expectAnswer(2, false, "order_no\nSO-10001\nSO-10002\n");
    expectAnswer(3, true, "");
    expectAnswer(4, true, 'No shared connection is named "Demo MySQL"');
    expectAnswer(5, true, "Unknown tool");
    expectAnswer(0, false, "databases shared: puricat_e2e");
    // Only the ticked database is named, whatever else the server holds.
    if (linkAnswers[6].error || linkAnswers[6].text !== "Shared databases: puricat_e2e") throw new Error(`list_databases: ${JSON.stringify(linkAnswers[6])}`);
    expectAnswer(7, true, 'Database "postgres" of "Demo PostgreSQL" is not shared');
    // Each call is in the panel with exactly what it was given; reads are in the activity log.
    await waitFor(() => all("[data-link-call]").length >= 7, "the calls in the panel", 20000);
    const callsShown = all("[data-link-call]").map((c) => `${c.dataset.linkCall}:${c.dataset.linkCallOk}`);
    const readCall = all("[data-link-call]").find((c) => c.dataset.linkCall === "run_select" && c.dataset.linkCallOk === "true");
    await click(readCall.querySelector("summary"), "what Claude Code was given");
    const given = await waitFor(() => readCall.querySelector("[data-link-call-output]")?.textContent, "the text given");
    if (given !== linkAnswers[2].text) throw new Error(`the panel shows ${JSON.stringify(given)}, the client got ${JSON.stringify(linkAnswers[2].text)}`);
    readCall.scrollIntoView({ block: "center" });
    const linkLog = (await invoke("agent_audit", { limit: 20 })).filter((e) => e.provider === "link").map((e) => `${e.event} ${e.connectionName}`);
    if (!linkLog.includes("read Demo PostgreSQL") || !linkLog.includes("read_failed Demo PostgreSQL")) throw new Error(`the activity log has: ${linkLog}`);
    await stage("link-calls", { linkAnswers: linkAnswers.map((a) => `${a.error ? "refused" : "ok"}: ${a.text.slice(0, 70)}`), callsShown, linkLog });

    // Showing (slice 2): a table, and a query with its rows, open in PuriCat's window. The
    // client is told that they opened and how many rows came back, never a value.
    await click(linkDialog().querySelector('button[aria-label="Close"]'), "close the link panel");
    await waitFor(() => !linkDialog() || linkDialog().dataset.state === "closed", "the link panel closed");
    const workspaceTabs = () => [...(document.querySelector('[role="tablist"]')?.querySelectorAll('[role="tab"]') ?? [])];
    const ordersWhere = "orders — Demo PostgreSQL › puricat_e2e › shop";
    const ordersWasOpen = workspaceTabs().some((t) => t.title === ordersWhere);
    const linkTabsBefore = workspaceTabs().length;
    const showSql = "SELECT order_no, status FROM shop.orders ORDER BY id";
    const shown = await linkClient([
      ["open_table", { ...pgTarget, schema: "shop", table: "orders" }],
      ["show_query", { ...pgTarget, sql: "DELETE FROM shop.orders" }],
      ["show_query", { connection: "Demo PostgreSQL", database: "postgres", sql: "SELECT 1" }],
      ["show_query", { ...pgTarget, sql: showSql }],
    ]);
    if (shown[0].error || !shown[0].text.startsWith('Opened the table "orders" of schema shop of database puricat_e2e on "Demo PostgreSQL"')) throw new Error(`open_table: ${JSON.stringify(shown[0])}`);
    if (!shown[1].error || !shown[1].text.includes("show_query shows reading statements only")) throw new Error(`show_query of a DELETE: ${JSON.stringify(shown[1])}`);
    if (!shown[2].error || !shown[2].text.includes('Database "postgres" of "Demo PostgreSQL" is not shared')) throw new Error(`show_query elsewhere: ${JSON.stringify(shown[2])}`);
    // The fixture has 1,250 orders: the tab gets the first 1,000, and the client is told so.
    const shownCount = /ran it there, read-only: (\d+) rows \(the first 1000; more exist\)\./.exec(shown[3].text)?.[1];
    if (shown[3].error || shownCount !== "1000" || shown[3].text.includes("SO-1000")) throw new Error(`show_query: ${JSON.stringify(shown[3])}`);
    // The refused calls opened nothing: the table (unless it was open already) and one query.
    await waitFor(() => workspaceTabs().length === linkTabsBefore + (ordersWasOpen ? 1 : 2), "the tabs Claude Code opened");
    if (!workspaceTabs().some((t) => t.title === ordersWhere)) throw new Error(`no tab for the table: ${workspaceTabs().map((t) => t.title)}`);
    await waitFor(() => sqlTab()?.__editor?.getValue() === showSql, "the query in front", 30000);
    await waitFor(() => gridCells().includes("SO-10001"), "its rows in the tab", 20000);
    const shownNote = document.querySelector(`${panelSel} [data-sql-link-note]`);
    if (shownNote?.dataset.sqlLinkNote !== "ran" || !shownNote.textContent.includes("“shop-site”")) throw new Error(`the note reads: ${shownNote?.outerHTML.slice(0, 300)}`);
    const shownRows = all(`${panelSel} [role="grid"] [role="row"]`).length - 1;
    // What the tab shows exports, though it was read on a connection of its own.
    const shownTabId = JSON.parse((await invoke("get_settings")).workspace).activeId;
    const shownExported = await invoke("export_result", { tab: shownTabId, result: 0, format: "csv", path: "__WORK__/link-show.csv" });
    if (String(shownExported) !== shownCount) throw new Error(`exported ${shownExported} rows of ${shownCount}`);
    const shownLog = (await invoke("agent_audit", { limit: 5 })).filter((e) => e.provider === "link").map((e) => `${e.event}: ${e.detail}`.slice(0, 90));
    if (!shownLog.some((l) => l.startsWith("read: Opened the query")) || !shownLog.some((l) => l.startsWith("read_failed: "))) throw new Error(`the activity log has: ${shownLog}`);
    await stage("link-show", { shown: shown.map((a) => `${a.error ? "refused" : "ok"}: ${a.text.slice(0, 110)}`), tabs: workspaceTabs().map((t) => t.title), shownRows, shownCount, shownExported, note: shownNote.textContent.trim(), shownLog });

    // Proposing (slice 3): a change Claude Code proposes waits for the person, and runs only
    // if they approve it here. The client learns what became of it by asking.
    const proposalIdOf = (a) => /^Proposal (\S+) \(/.exec(a.text)?.[1];
    const proposalRow = (id) => document.querySelector(`[data-link-proposal-id="${id}"]`);
    const proposalCard = (id) => proposalRow(id)?.querySelector("[data-agent-proposal]");
    const proposalButton = (id, label) => {
      const b = exact(`[data-link-proposal-id="${id}"] button`, label);
      return b && !b.disabled ? b : null;
    };
    const openReview = () => document.querySelector('[data-agent-review][data-state="open"]');
    const reviewButton = (label) => exact('[data-agent-review][data-state="open"] button', label);
    const linkWaiting = () => document.querySelector("[data-link-open] [data-link-waiting]")?.dataset.linkWaiting ?? "0";
    const aiToggle = () => document.querySelector('button[aria-label="Toggle AI panel"]');
    const linkAudit = async () => (await invoke("agent_audit", { limit: 30 })).filter((e) => e.provider === "link").map((e) => `${e.event} ${e.connectionName}`);
    const notesSql = "CREATE TABLE shop.link_notes (id int PRIMARY KEY, note text);\nINSERT INTO shop.link_notes VALUES (1, 'from Claude Code');";
    const [proposedNotes, notesBefore] = await linkClient([
      ["propose_sql", { ...pgTarget, sql: notesSql, reason: "A table for notes about orders" }],
      ["run_select", { ...pgTarget, sql: "SELECT note FROM shop.link_notes" }],
    ]);
    const notesId = proposalIdOf(proposedNotes);
    if (proposedNotes.error || !notesId || !proposedNotes.text.includes('(2 statements) for database puricat_e2e on "Demo PostgreSQL" is waiting for the person in PuriCat. It has NOT run')) throw new Error(`propose_sql: ${JSON.stringify(proposedNotes)}`);
    // Nothing ran: the table is not there.
    if (!notesBefore.error || !notesBefore.text.includes("does not exist")) throw new Error(`before approval the table answers: ${JSON.stringify(notesBefore)}`);
    // It is announced, never asked: a toast, a count on the link button, a dot on the AI
    // toggle while the AI panel is closed. No question opens by itself, so no stray Enter runs it.
    const arrived = await waitFor(() => withText("[data-sonner-toast]", "Claude Code in shop-site proposes a change"), "the proposal's toast");
    const arrivedText = flat(arrived);
    if (!arrivedText.includes("Demo PostgreSQL · puricat_e2e. Nothing runs until you approve it.")) throw new Error(`the toast reads: ${arrivedText}`);
    await waitFor(() => linkWaiting() === "1", "the count on the link button");
    if (document.querySelector('[role="alertdialog"]')) throw new Error("a proposal opened a question by itself");
    await click(aiToggle(), "close the AI panel");
    await waitFor(() => document.querySelector("[data-titlebar-link-waiting]"), "the dot on the AI toggle");
    await click(arrived.querySelector("[data-button]"), "Review, in the toast");
    await waitFor(() => linkDialog()?.dataset.state === "open" && proposalCard(notesId)?.dataset.state === "pending", "the proposal in the link panel");
    // Its toast has done its job once the panel is open.
    const liveToast = (text) => all("[data-sonner-toast]").find((t) => t.dataset.removed !== "true" && flat(t).includes(text));
    await waitFor(() => !liveToast("Claude Code in shop-site proposes a change"), "the proposal's toast gone");
    const proposalsTitle = flat(document.querySelector("[data-link-proposals]"));
    if (!proposalsTitle.includes("1 proposal waits for your decision")) throw new Error(`the proposals section reads: ${proposalsTitle.slice(0, 200)}`);
    const notesFrom = flat(proposalRow(notesId).firstElementChild);
    if (!notesFrom.startsWith("From shop-site") || !notesFrom.includes("Demo PostgreSQL · puricat_e2e")) throw new Error(`the proposal says: ${notesFrom}`);
    // Approving goes through the same review as the AI panel's, with where it came from.
    await click(await waitFor(() => proposalButton(notesId, "Review and run…"), "Review and run…, enabled", 20000), "review the proposal");
    const notesReview = await waitFor(openReview, "the review dialog");
    const reviewTitle = flat(notesReview.querySelector("h2"));
    if (reviewTitle !== "Run the change Claude Code proposed?") throw new Error(`the review is titled: ${reviewTitle}`);
    const reviewSource = flat(notesReview.querySelector("[data-agent-review-source]"));
    if (!reviewSource.startsWith("Proposed by claude-code") || !reviewSource.includes("/shop-site")) throw new Error(`the review names: ${reviewSource}`);
    const reviewFocus = await waitFor(() => notesReview.contains(document.activeElement) && document.activeElement.textContent.trim(), "focus in the review");
    if (reviewFocus !== "Cancel") throw new Error(`the review starts on "${reviewFocus}"`);
    await stage("link-propose-review", {
      proposed: proposedNotes.text.replace(notesId, "…"),
      notesBefore: notesBefore.text.slice(0, 120),
      toast: arrivedText,
      proposalsTitle: proposalsTitle.slice(0, 60),
      notesFrom: notesFrom.replace(/\d{1,2}:\d{2}:\d{2}.*$/, "…"),
      reviewTitle,
      reviewSource: reviewSource.replace(/\/\S+\/shop-site/, "…/shop-site"),
      reviewFocus,
    });
    await click(reviewButton("Approve and run"), "approve and run");
    await waitFor(() => proposalCard(notesId)?.dataset.state === "done", "the proposal run", 30000);
    await waitFor(() => !document.querySelector("[data-titlebar-link-waiting]"), "the dot on the AI toggle gone");
    const [notesStatus, notesAfter] = await linkClient([
      ["proposal_status", { id: notesId }],
      ["run_select", { ...pgTarget, sql: "SELECT note FROM shop.link_notes" }],
    ]);
    if (notesStatus.error || !notesStatus.text.includes("approved by the person and run") || !notesStatus.text.includes("2. INSERT INTO shop.link_notes VALUES (1, 'from Claude Code') — 1 row changed")) throw new Error(`proposal_status: ${JSON.stringify(notesStatus)}`);
    if (notesAfter.error || !notesAfter.text.includes("note\nfrom Claude Code")) throw new Error(`after approval the table answers: ${JSON.stringify(notesAfter)}`);
    const proposeLog = await linkAudit();
    if (!["proposed", "approved", "executed"].every((e) => proposeLog.includes(`${e} Demo PostgreSQL`))) throw new Error(`the activity log has: ${proposeLog}`);
    await stage("link-propose", { notesStatus: notesStatus.text.replace(notesId, "…"), notesAfter: notesAfter.text, proposeLog });

    // Held back by the row limit, then run without it; and one turned down.
    const heldSql = "UPDATE shop.orders SET status = status WHERE id <= 20";
    const [proposedHeld, proposedDelete] = await linkClient([
      ["propose_sql", { ...pgTarget, sql: heldSql }],
      ["propose_sql", { ...pgTarget, sql: "DELETE FROM shop.orders", reason: "Start the orders over" }],
    ]);
    const heldId = proposalIdOf(proposedHeld);
    const deleteId = proposalIdOf(proposedDelete);
    if (!heldId || !deleteId) throw new Error(`the proposals: ${JSON.stringify([proposedHeld, proposedDelete])}`);
    await waitFor(() => proposalCard(heldId)?.dataset.state === "pending" && proposalCard(deleteId)?.dataset.state === "pending", "two proposals waiting");
    // Proposed while the panel is open: they appear there, without a toast.
    if (liveToast("Claude Code in shop-site proposes a change")) throw new Error("a toast for a proposal the panel already shows");
    // What waits comes before what was decided.
    const proposalOrder = all("[data-link-proposal-id]").map((r) => r.dataset.linkProposalId);
    if (proposalOrder.indexOf(notesId) < Math.max(proposalOrder.indexOf(heldId), proposalOrder.indexOf(deleteId))) throw new Error(`the proposals are in the order ${proposalOrder}`);
    const deleteCard = flat(proposalCard(deleteId));
    await click(proposalButton(deleteId, "Reject"), "reject the DELETE");
    await waitFor(() => proposalCard(deleteId)?.dataset.state === "rejected", "the DELETE rejected");
    await click(await waitFor(() => proposalButton(heldId, "Review and run…"), "Review and run… for the UPDATE"), "review the UPDATE");
    await waitFor(openReview, "the review dialog");
    await click(reviewButton("Approve and run"), "approve the UPDATE");
    await waitFor(() => proposalCard(heldId)?.dataset.state === "blocked", "the UPDATE held back by the row limit", 30000);
    const [heldStatus] = await linkClient([["proposal_status", { id: heldId }]]);
    if (heldStatus.error || !heldStatus.text.includes("held back by the row limit: it would have changed 20 rows") || !heldStatus.text.includes("has not decided")) throw new Error(`proposal_status when held back: ${JSON.stringify(heldStatus)}`);
    const heldCard = flat(proposalCard(heldId));
    await click(await waitFor(() => proposalButton(heldId, "Run without the limit…"), "Run without the limit…"), "run without the limit");
    const lift = await waitFor(openReview, "the review without the limit");
    const liftTitle = flat(lift.querySelector("h2"));
    await click(reviewButton("Run anyway"), "run anyway");
    await waitFor(() => proposalCard(heldId)?.dataset.state === "done", "the UPDATE run", 30000);
    const [liftedStatus, deleteStatus, ordersCount] = await linkClient([
      ["proposal_status", { id: heldId }],
      ["proposal_status", { id: deleteId }],
      ["run_select", { ...pgTarget, sql: "SELECT count(*) AS n FROM shop.orders" }],
    ]);
    if (liftedStatus.error || !liftedStatus.text.includes("approved by the person and run") || !liftedStatus.text.includes("— 20 rows changed")) throw new Error(`proposal_status after the limit was lifted: ${JSON.stringify(liftedStatus)}`);
    if (deleteStatus.error || !deleteStatus.text.includes("the person turned it down. Nothing ran.")) throw new Error(`proposal_status of the rejected one: ${JSON.stringify(deleteStatus)}`);
    if (ordersCount.error || !ordersCount.text.includes("n\n1250")) throw new Error(`orders after the rejection: ${JSON.stringify(ordersCount)}`);
    await stage("link-propose-decide", {
      heldStatus: heldStatus.text.replace(heldId, "…"),
      heldCard: heldCard.slice(0, 200),
      liftTitle,
      liftedStatus: liftedStatus.text.replace(heldId, "…"),
      deleteCard: deleteCard.slice(0, 200),
      deleteStatus: deleteStatus.text.replace(deleteId, "…"),
      ordersCount: ordersCount.text,
    });

    // Leave the database as it was: the table goes the same way it came.
    const [proposedDrop] = await linkClient([["propose_sql", { ...pgTarget, sql: "DROP TABLE shop.link_notes" }]]);
    const dropId = proposalIdOf(proposedDrop);
    await click(await waitFor(() => proposalButton(dropId, "Review and run…"), "Review and run… for the DROP"), "review the DROP");
    const dropReview = flat(await waitFor(openReview, "the review of the DROP"));
    await click(reviewButton("Approve and run"), "approve the DROP");
    await waitFor(() => proposalCard(dropId)?.dataset.state === "done", "the DROP run", 30000);
    await click(linkDialog().querySelector('button[aria-label="Close"]'), "close the link panel");
    await waitFor(() => !linkDialog() || linkDialog().dataset.state === "closed", "the link panel closed");
    await click(aiToggle(), "open the AI panel again");
    await waitFor(() => document.querySelector("[data-link-open] button"), "the link button");
    if (linkWaiting() !== "0") throw new Error(`the link button still counts ${linkWaiting()} waiting`);
    log.push({ stage: "link-propose-cleanup", dropReview: dropReview.slice(0, 300) });

    // Shared for its structure only: the query opens, unrun, and says so.
    const pgLinkId = (await invoke("list_connections")).find((c) => c.name === "Demo PostgreSQL").id;
    await invoke("link_set_share", { connectionId: pgLinkId, level: "structure" });
    const unrunSql = "SELECT count(*) FROM shop.orders";
    const unrun = (await linkClient([["show_query", { ...pgTarget, sql: unrunSql }]]))[0];
    if (unrun.error || !unrun.text.includes('did not run it: "Demo PostgreSQL" is shared for its structure only')) throw new Error(`show_query on structure: ${JSON.stringify(unrun)}`);
    await waitFor(() => sqlTab()?.__editor?.getValue() === unrunSql, "the unrun query in front", 30000);
    const unrunNote = await waitFor(() => document.querySelector(`${panelSel} [data-sql-link-note]`), "its note");
    if (unrunNote.dataset.sqlLinkNote !== "not-run") throw new Error(`the note says ${unrunNote.dataset.sqlLinkNote}`);
    if (document.querySelector(`${panelSel} [role="grid"]`)) throw new Error("an unrun query shows rows");
    await stage("link-show-unrun", { unrun: unrun.text.slice(0, 160), note: unrunNote.textContent.trim() });
    await click(await waitFor(() => document.querySelector("[data-link-open] button"), "the link button"), "open the link panel again");
    await waitFor(() => linkDialog()?.querySelector("[data-link-command]"), "the link panel");

    // At the structure level, what became of a proposal is told without counts or the
    // server's messages; a change can still be proposed.
    const [unrowedStatus, proposedLate] = await linkClient([
      ["proposal_status", { id: heldId }],
      ["propose_sql", { ...pgTarget, sql: "DELETE FROM shop.orders WHERE id = 1" }],
    ]);
    if (
      unrowedStatus.error ||
      unrowedStatus.text.includes("rows changed") ||
      !unrowedStatus.text.includes(`1. ${heldSql} — ran`) ||
      !unrowedStatus.text.includes("Row counts and the server's messages are shown to the person in PuriCat, not here")
    )
      throw new Error(`proposal_status on structure: ${JSON.stringify(unrowedStatus)}`);
    const lateId = proposalIdOf(proposedLate);
    await waitFor(() => lateId && proposalCard(lateId)?.dataset.state === "pending", "the late proposal waiting");

    // Off again: the socket is gone, and what was shared is put back.
    await click(linkSwitch(), "turn the link off");
    await waitFor(() => linkState().includes("Off"), "the link off");
    // A proposal still waiting is withdrawn with it, and can no longer be approved.
    await waitFor(() => proposalCard(lateId)?.dataset.state === "withdrawn", "the waiting proposal withdrawn");
    const withdrawnNote = flat(proposalCard(lateId).querySelector("[data-agent-proposal-withdrawn]"));
    if (withdrawnNote !== "Withdrawn before it ran: the link was turned off. Nothing was run.") throw new Error(`the withdrawn proposal says: ${withdrawnNote}`);
    if (exact(`[data-link-proposal-id="${lateId}"] button`, "Review and run…")) throw new Error("a withdrawn proposal can still be approved");
    const withdrawnRun = await invoke("agent_proposal_run", { id: lateId, liftLimit: false }).then(
      () => "ran",
      (e) => (typeof e === "string" ? e : JSON.stringify(e)),
    );
    if (!withdrawnRun.includes("This proposal was withdrawn")) throw new Error(`approving a withdrawn proposal: ${withdrawnRun}`);
    const withdrawnLog = await linkAudit();
    if (!withdrawnLog.includes("withdrawn Demo PostgreSQL")) throw new Error(`the activity log has: ${withdrawnLog}`);
    proposalCard(lateId).scrollIntoView({ block: "center" });
    await stage("link-propose-withdrawn", { unrowedStatus: unrowedStatus.text.replace(heldId, "…"), proposedLate: proposedLate.text.replace(lateId, "…"), withdrawnNote, withdrawnRun, withdrawnLog: withdrawnLog.slice(0, 3) });
    const afterOff = (await linkClient([["list_connections", {}]]))[0];
    if (!afterOff.error || !afterOff.text.startsWith("PuriCat is not open")) throw new Error(`after the link was turned off: ${JSON.stringify(afterOff)}`);
    await click(linkLevel("Demo PostgreSQL", "Not shared"), "stop sharing Demo PostgreSQL");
    await waitFor(() => linkRow("Demo PostgreSQL")?.dataset.linkLevel === "none" && !pgDatabases(), "Demo PostgreSQL not shared");
    await click(linkDialog().querySelector('button[aria-label="Close"]'), "close the link panel");
    await waitFor(() => !linkDialog() || linkDialog().dataset.state === "closed", "the link panel closed");
    await rightClick(treeRow("Link Production"));
    await click(await waitFor(() => menuItem("Delete…"), "delete the Production connection"), "delete");
    await click(await waitFor(() => exact('[role="alertdialog"] button', "Delete connection"), "the delete confirmation"), "confirm delete");
    await waitFor(() => !treeRow("Link Production"), "the Production connection gone");

    // ---- SQLite: a database file, from the connection form to a saved edit --------------
    await click(document.querySelector('button[aria-label="New connection"]'), "new connection");
    await waitFor(dialog, "connection dialog");
    await click(document.querySelector('[role="dialog"] [data-engine="sqlite"]'), "sqlite engine");
    const fileInput = await waitFor(() => document.querySelector('[role="dialog"] [data-sqlite-file]'), "the file field");
    const readOnlySwitch = () => document.querySelector('[role="dialog"] [role="switch"]');
    const sqliteForm = {
      // Nothing of a server is asked for a file, and a new file connection starts read-only.
      serverFields: ["Host", "Port", "Username", "Password", "TLS"].filter((label) =>
        all('[role="dialog"] label').some((l) => l.querySelector("span")?.textContent.trim().startsWith(label)),
      ),
      readOnlyByDefault: readOnlySwitch().getAttribute("aria-checked"),
    };
    if (sqliteForm.serverFields.length > 0 || sqliteForm.readOnlyByDefault !== "true") throw new Error(`the SQLite form is not what it should be: ${JSON.stringify(sqliteForm)}`);
    await type(field("Name"), "Demo SQLite");
    const testFile = async (path) => {
      await type(fileInput, path);
      await waitFor(() => !document.querySelector('[role="dialog"] [data-test-result]'), "the earlier test result to go");
      await click(exact('[role="dialog"] button', "Test connection"), "test");
      return (await waitFor(() => document.querySelector('[role="dialog"] [data-test-result]'), `test result for ${path}`, 20000)).textContent.replace(/\s+/g, " ").trim();
    };
    // A file that is something else, and a path that does not exist: clear refusals.
    const notADatabase = await testFile("__WORK__/export.csv");
    if (!notADatabase.includes("not a SQLite database")) throw new Error(`a CSV file was not refused as it should be: ${notADatabase}`);
    const missingFile = await testFile("__WORK__/nothing-here.sqlite");
    if (missingFile.startsWith("Connected")) throw new Error("a file that does not exist reported success");
    const sqliteTest = await testFile("__WORK__/demo.sqlite");
    if (!sqliteTest.startsWith("Connected to SQLite 3.")) throw new Error(`SQLite test failed: ${sqliteTest}`);
    await stage("dialog-sqlite", { sqliteForm, notADatabase, missingFile, sqliteTest });
    await save();

    // Its tables are listed at once (the file's one database is opened for you), and as the
    // connection is read-only the table cannot be edited.
    await click(treeRow("Demo SQLite"), "sqlite node");
    await click(await waitFor(() => treeRow("books"), "sqlite tables"), "books");
    await waitFor(() => cellText(0, 1) === "ธรรมบท ภาค ๑", "sqlite rows");
    const sqliteReadOnly = { state: editState(), firstRow: gridCells(), footer: footer(), tree: all("[data-tree-row]").map(rowLabel).filter((x) => ["main", "books", "tags", "long_books"].includes(x)) };
    if (sqliteReadOnly.state !== "read-only") throw new Error("a read-only SQLite connection shows an editable table");
    // 2^53 + 1 and a blob, exactly as stored.
    if (cellText(2, 2) !== "9007199254740993" || cellText(0, 6) !== "0x89504E47") throw new Error(`SQLite values are not shown exactly: ${cellText(2, 2)}, ${cellText(0, 6)}`);

    // Turn read-only off in the connection form; the session is opened again with it.
    await rightClick(treeRow("Demo SQLite"));
    await click(await waitFor(() => menuItem("Edit…"), "context menu"), "edit connection");
    await waitFor(() => document.querySelector('[role="dialog"] [data-sqlite-file]')?.value === "__WORK__/demo.sqlite", "the form of the saved connection");
    await click(readOnlySwitch(), "read-only off");
    await waitFor(() => readOnlySwitch().getAttribute("aria-checked") === "false", "switch off");
    await click(exact('[role="dialog"] button', "Save"), "save connection");
    await waitFor(() => !dialog(), "dialog to close");
    await click(treeRow("Demo SQLite"), "sqlite node again");
    await waitFor(() => editState() === "editable" && cellText(0, 1) === "ธรรมบท ภาค ๑", "an editable table", 20000);

    // An edit, and text that is not a number for a column of numbers: SQLite would store
    // it, PuriCat refuses the save and keeps what was typed.
    mouse(cellAt(0, 1), "dblclick");
    await typeInEditor("ธรรมบท ภาค ๑ (ตรวจแล้ว)");
    await waitFor(() => cellAt(0, 1)?.dataset.edited === "true", "staged title");
    mouse(cellAt(0, 3), "dblclick");
    await typeInEditor("many");
    await waitFor(() => cellAt(0, 3)?.dataset.edited === "true", "staged pages");
    await click(panelButton("Save"), "save with a bad number");
    const sqliteRefused = (await waitFor(() => document.querySelector(`${panelSel} [data-save-error]`), "the refusal")).textContent.replace(/\s+/g, " ").trim();
    if (!sqliteRefused.includes("not a number")) throw new Error(`the bad number was not refused as it should be: ${sqliteRefused}`);
    if (cellText(0, 1) !== "ธรรมบท ภาค ๑ (ตรวจแล้ว)") throw new Error("the staged title was lost after the refused save");
    await gridKey("z", { metaKey: true });
    await waitFor(() => cellText(0, 3) === "248", "the bad number undone");
    await click(panelButton("Save"), "save");
    await waitFor(() => !document.querySelector(`${panelSel} [data-dirty-bar]`) && cellText(0, 1) === "ธรรมบท ภาค ๑ (ตรวจแล้ว)" && cellAt(0, 1).dataset.edited !== "true", "saved and reloaded", 15000);
    await stage("sqlite-books", { sqliteReadOnly, sqliteRefused, firstRow: gridCells(), footer: footer() });

    // A query tab on the file: what SQLite really stores, and a statement of its own dialect.
    await rightClick(treeRow("Demo SQLite"));
    await click(await waitFor(() => menuItemWith("New query"), "new query menu"), "new query");
    await waitFor(() => sqlTab()?.__editor && activePanel().textContent.includes("Demo SQLite"), "sqlite query tab", 30000);
    await runSql("SELECT title, typeof(price) AS stored_as, price FROM books ORDER BY id;\nPRAGMA table_info(tags);");
    await waitFor(() => gridCells().includes("ธรรมบท ภาค ๑ (ตรวจแล้ว)"), "sqlite result rows", 20000);
    await stage("sqlite-sql", {
      row: gridCells(),
      tabs: all(`${panelSel} [role="tab"]`).map((b) => b.textContent.replace(/\s+/g, " ").trim()),
      summary: document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent.trim(),
    });

    // ---- SSH tunnel: a server not seen before, its key checked, the database through it --
    // The runner starts an sshd of its own; without one this computer has no SSH server to
    // test against, and the placeholders stay as they are.
    const sshPort = "__SSH_PORT__";
    if (!sshPort.startsWith("__")) {
      const flatText = (el) => el.textContent.replace(/\s+/g, " ").trim();
      await click(document.querySelector('button[aria-label="New connection"]'), "new connection");
      await waitFor(dialog, "connection dialog");
      await type(field("Name"), "Shop through SSH");
      await type(field("Host"), "127.0.0.1");
      await type(field("Username"), "__MYSQL_USER__");
      await click(document.querySelector('[role="dialog"] [data-ssh] [role="switch"]'), "connect through SSH");
      await type(await waitFor(() => document.querySelector("[data-ssh-host]"), "the SSH fields"), "127.0.0.1");
      await type(document.querySelector("[data-ssh-port]"), sshPort);
      await type(document.querySelector("[data-ssh-key]"), "__SSH_KEY__");
      // The host is now as the SSH server sees it, and the certificate's name cannot be
      // checked through a tunnel: that mode is not offered.
      const hostLabel = flatText(maybeField("Database host").closest("label").querySelector("span"));
      const verifyFullOffered = !field("TLS / SSL").querySelector('option[value="verify-full"]').disabled;
      if (verifyFullOffered) throw new Error("“Verify full” is offered through an SSH tunnel");
      await click(exact('[role="dialog"] button', "Test connection"), "test through SSH");
      // Its key is unknown: shown to check, not trusted by itself and not only an error.
      const fingerprintsIn = (root) => [...root.querySelectorAll("[data-fingerprint]")].map((e) => e.textContent.trim());
      await waitFor(() => document.querySelector('[role="dialog"] [data-host-key] [data-fingerprint]'), "the unknown server's key", 20000);
      const unknownKey = flatText(document.querySelector('[role="dialog"] [data-host-key]'));
      const shownFingerprints = fingerprintsIn(dialog());
      if (JSON.stringify(shownFingerprints) !== JSON.stringify(["__SSH_FINGERPRINT__"])) throw new Error(`the dialog shows ${shownFingerprints}, not the server's own key`);
      if (document.querySelector('[role="dialog"] [data-test-result]')) throw new Error("the unknown key was reported as a failure too");
      await stage("ssh-unknown-server", { hostLabel, unknownKey });
      // Saved without trusting it: connecting from the side bar asks the same, in a dialog.
      await save();
      const sshRow = await waitFor(() => treeRow("Shop through SSH"), "the SSH connection in the tree");
      const place = sshRow.getAttribute("title") ?? sshRow.querySelector("[title]")?.getAttribute("title");
      await click(sshRow, "connect through SSH");
      const checkLink = await waitFor(() => exact("button", "Check the server's key"), "the side bar's offer to check the key", 20000);
      const refusedInTree = flatText(checkLink.parentElement);
      await click(checkLink, "check the server's key");
      await waitFor(() => dialog()?.querySelector("[data-fingerprint]"), "the key in its own dialog", 20000);
      const treeFingerprints = fingerprintsIn(dialog());
      if (JSON.stringify(treeFingerprints) !== JSON.stringify(shownFingerprints)) throw new Error(`the side bar's check shows ${treeFingerprints}`);
      await stage("ssh-check-key", { refusedInTree, place, dialogTitle: flatText(dialog().querySelector("h2")) });
      await click(exact('[role="dialog"] button', "Trust and connect"), "trust and connect");
      await waitFor(() => !dialog(), "the key dialog to close");
      // Trusted: the server's databases, through the tunnel.
      const sshGroup = () => treeRow("Shop through SSH")?.closest('[role="group"]');
      const sshDb = await waitFor(() => [...(sshGroup()?.querySelectorAll("[data-tree-row]") ?? [])].find((r) => rowLabel(r) === "puricat_e2e"), "databases through the tunnel", 20000);
      await click(sshDb, "the database through SSH");
      const sshOrders = await waitFor(() => [...sshGroup().querySelectorAll("[data-tree-row]")].find((r) => rowLabel(r) === "orders"), "tables through the tunnel");
      await click(sshOrders, "orders through SSH");
      await waitFor(() => activePanel()?.textContent.includes("Shop through SSH") && gridCells().includes("SO-10001"), "rows through the tunnel", 20000);
      await stage("ssh-browse", { firstRow: gridCells(), footer: footer() });
    }

    // ---- SQL Server: connect, browse, read rows and run T-SQL; nothing else yet ----------
    // The runner makes a database and a login that can only read it, on the local container
    // of TESTING.md; without one the placeholders stay as they are.
    const mssqlPort = "__MSSQL_PORT__";
    if (!mssqlPort.startsWith("__")) {
      const flat = (el) => el.textContent.replace(/\s+/g, " ").trim();
      const menuOf = async (row, what) => {
        await rightClick(row);
        const items = await waitFor(() => {
          const open = all(`[role="menu"]${OPEN} [role="menuitem"]`);
          return open.length > 0 && open;
        }, what);
        const texts = items.map(flat);
        await key("Escape");
        await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), `${what} to close`);
        return texts;
      };
      await click(document.querySelector('button[aria-label="New connection"]'), "new connection");
      await waitFor(dialog, "connection dialog");
      await click(document.querySelector('[role="dialog"] [data-engine="sqlserver"]'), "SQL Server");
      const note = flat(await waitFor(() => document.querySelector("[data-sqlserver-note]"), "what this version does with SQL Server"));
      // There is no read-only session to ask SQL Server for: its query tabs can write.
      const readOnly = document.querySelector('[role="dialog"] [role="switch"][aria-label="Read-only session"]');
      if (!readOnly?.disabled || readOnly.getAttribute("aria-checked") === "true") throw new Error("a read-only session is offered for SQL Server");
      const defaultPort = field("Port").value;
      await type(field("Name"), "Shop on SQL Server");
      await type(field("Host"), "127.0.0.1");
      await type(field("Port"), mssqlPort);
      await type(field("Username"), "puricat_e2e");
      await type(field("Password"), "__MSSQL_PASSWORD__");
      await click(exact('[role="dialog"] button', "Test connection"), "test SQL Server");
      const tested = flat(await waitFor(() => document.querySelector('[role="dialog"] [data-test-result]'), "the SQL Server test", 20000));
      if (!tested.startsWith("Connected to SQL Server 20")) throw new Error(`SQL Server test: ${tested}`);
      await stage("sqlserver-dialog", { note, defaultPort, tested });
      await save();

      // Its databases, schemas, tables and views.
      const msRow = await waitFor(() => treeRow("Shop on SQL Server"), "the SQL Server connection in the tree");
      await click(msRow, "connect to SQL Server");
      const msGroup = () => treeRow("Shop on SQL Server")?.closest('[role="group"]');
      const inMs = (label) => [...(msGroup()?.querySelectorAll("[data-tree-row]") ?? [])].find((r) => rowLabel(r) === label);
      const msDb = await waitFor(() => inMs("puricat_e2e"), "SQL Server's databases", 20000);
      await click(msDb, "the database on SQL Server");
      const salesRow = await waitFor(() => inMs("sales"), "its schemas");
      await click(salesRow, "the sales schema");
      const ordersRow = await waitFor(() => inMs("orders"), "the tables of sales");
      // "Views" starts closed, as on the other engines.
      const msViews = await waitFor(() => [...(msGroup()?.querySelectorAll("[data-tree-row]") ?? [])].find((r) => rowLabel(r).startsWith("Views (")), "the views group of sales");
      await click(msViews, "the views of sales");
      await waitFor(() => inMs("big_orders"), "the views of sales");
      const tree = [...msGroup().querySelectorAll("[data-tree-row]")].map(rowLabel);
      // Only what this version does is offered: query tabs, but no changes and no other tools.
      const menus = {
        connection: await menuOf(treeRow("Shop on SQL Server"), "the connection's menu"),
        database: await menuOf(inMs("puricat_e2e"), "the database's menu"),
        schema: await menuOf(inMs("sales"), "the schema's menu"),
        table: await menuOf(inMs("orders"), "the table's menu"),
      };
      const offered = Object.values(menus).flat();
      const notYet = ["New database", "Users", "Sessions", "Find", "Compare", "New table", "New view", "Rename", "Change", "Copy rows", "Empty", "Drop", "Back up"];
      const leaked = offered.filter((item) => notYet.some((x) => item.startsWith(x)));
      if (leaked.length) throw new Error(`SQL Server offers ${leaked.join(", ")}`);
      if (!["New query", "Open SQL file…"].every((x) => menus.connection.some((item) => item.startsWith(x)))) throw new Error(`the connection's menu: ${menus.connection}`);
      if (menus.table.join() !== "Open data,Definition…,Copy name") throw new Error(`the table's menu: ${menus.table}`);
      if (menus.schema.join() !== "Refresh") throw new Error(`the schema's menu: ${menus.schema}`);
      if (menus.database.join() !== "New query,Open SQL file…,Copy name,Refresh") throw new Error(`the database's menu: ${menus.database}`);

      // Rows, read only.
      await click(inMs("orders"), "orders on SQL Server");
      await waitFor(() => activePanel()?.textContent.includes("Shop on SQL Server") && gridCells().includes("SO-20001"), "rows from SQL Server", 20000);
      const msFirstRow = gridCells();
      if (!msFirstRow.includes("สมชาย ใจดี") || !msFirstRow.includes("1250.00") || !msFirstRow.includes("2026-12-01 09:30:00")) throw new Error(`the first row: ${msFirstRow}`);
      if (editState() !== "read-only") throw new Error(`a SQL Server table is ${editState()}`);
      await stage("sqlserver-browse", { tree, menus, firstRow: msFirstRow, footer: footer() });

      // A shortened cell, whole: read by the row's key.
      const NOTE_MS = 6;
      const shortened = cellText(1, NOTE_MS).length;
      mouse(cellAt(1, NOTE_MS), "dblclick");
      const msBox = await waitFor(() => document.querySelector("[data-cell-dialog] [data-cell-value]"), "the whole note from SQL Server", 15000);
      await waitFor(() => msBox.value.length === 1802, "all 1802 characters of the note");
      if (!msBox.readOnly) throw new Error("the whole value of a SQL Server cell can be edited");
      await stage("sqlserver-cell", { shortened, whole: msBox.value.length, where: document.querySelector("[data-cell-dialog] [data-cell-where]")?.textContent.trim() });
      await key("Escape");
      await waitFor(() => all("[data-cell-dialog]").every((d) => d.dataset.state === "closed"), "the SQL Server cell closed");

      // Filters: a decimal compared as a number, a Thai name found by a part of it, both
      // holding; a value a bit cannot hold refused with the reason; a cell's own value.
      const MS_CODE = 1;
      const msCodes = () => columnCells(MS_CODE);
      await click(await waitFor(() => document.querySelector(`${panelSel} [data-filter-toggle]`), "the filter button on SQL Server"), "filter on SQL Server");
      await waitFor(filterBar, "the filter bar on SQL Server");
      await condition(0, "total", "greater", "1000");
      const msOffered = [...filterRows()[0].querySelectorAll("select")[1].options].map((o) => o.value);
      filterRows()[0].querySelector("input").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      await waitFor(() => footer()?.includes("1 condition applied") && msCodes().join() === "SO-20001,SO-20003", "orders over 1,000 on SQL Server", 15000);
      await click(panelButton("Add condition"), "add a condition on SQL Server");
      await condition(1, "customer", "contains", "ใจ");
      await click(panelButton("Apply"), "apply on SQL Server");
      await waitFor(() => filterCount() === "2" && msCodes().join() === "SO-20001", "both conditions on SQL Server", 15000);
      const msFiltered = { offered: msOffered, codes: msCodes(), footer: footer() };
      await click(all(`${panelSel} button`).filter((b) => b.textContent.trim() === "Clear filter").pop(), "clear the SQL Server filter");
      await waitFor(() => filterCount() === "0" && msCodes().length === 3, "every SQL Server order again");
      await condition(0, "paid", "equals", "2");
      await click(panelButton("Apply"), "apply a bit that cannot be");
      await waitFor(() => activePanel().textContent.includes("Could not load the table"), "the refusal on SQL Server");
      const msRefusal = all(`${panelSel} *`).find((e) => e.children.length === 0 && e.textContent.includes("1, 0, true or false"))?.textContent.trim();
      if (!msRefusal) throw new Error("the reason a SQL Server filter was refused is not shown");
      await click(all(`${panelSel} button`).filter((b) => b.textContent.trim() === "Clear filter").pop(), "clear after the refusal");
      await waitFor(() => filterCount() === "0" && msCodes().length === 3, "SQL Server orders after the refusal");
      await selectCell(1, MS_CODE);
      await rightClick(cellAt(1, MS_CODE));
      await click(await waitFor(() => menuItem("Filter by this value"), "a SQL Server cell's menu"), "filter by this SQL Server value");
      await waitFor(() => filterCount() === "1" && msCodes().join() === "SO-20002", "the SQL Server filter from a cell", 15000);
      await stage("sqlserver-filter", { ...msFiltered, refusal: msRefusal, fromCell: msCodes() });
      await click(all(`${panelSel} button`).filter((b) => b.textContent.trim() === "Clear filter").pop(), "clear the cell's filter");
      await waitFor(() => filterCount() === "0" && msCodes().length === 3, "every SQL Server order, at the end");

      // Definition, as the runner's login sees it: it may read rows only, so the table's
      // default is marked as not readable, and the view's text is not given at all.
      await rightClick(inMs("orders"));
      await click(await waitFor(() => menuItem("Definition…"), "Definition of the SQL Server table"), "definition on SQL Server");
      const msDefinition = await waitFor(() => tableDialog("definition")?.querySelector("[data-definition]")?.textContent, "the SQL Server table's definition", 15000);
      for (const part of [
        "-- Parts of this definition are not readable by this account (it needs VIEW DEFINITION),",
        "CREATE TABLE [sales].[orders] (",
        "    [id] int IDENTITY(1,1) NOT NULL,",
        "    [code] varchar(20) NOT NULL,",
        "    [placed] datetime2(0) NOT NULL,",
        "    [total] decimal(12,2) NOT NULL,",
        "DEFAULT (/* not readable */)",
        "PRIMARY KEY CLUSTERED ([id])",
      ]) {
        if (!msDefinition.includes(part)) throw new Error(`the SQL Server definition lacks ${JSON.stringify(part)}: ${msDefinition}`);
      }
      const msDefinitionSource = tableDialog().querySelector("[data-definition-source]").textContent.trim();
      if (!msDefinitionSource.includes("SQL Server has no statement") || !msDefinitionSource.includes("Script Table as")) throw new Error(`SQL Server definition note: ${msDefinitionSource}`);
      await click(tableButton("Open in query tab"), "open the SQL Server definition in a query tab");
      await waitFor(() => !tableDialog(), "the SQL Server definition dialog to close");
      const msDefinitionTab = await waitFor(() => document.querySelector(`${panelSel} [data-sql-tab]`)?.__editor?.getValue(), "the SQL Server definition in a query tab", 30000);
      if (msDefinitionTab !== msDefinition) throw new Error(`the SQL Server query tab holds ${JSON.stringify(msDefinitionTab).slice(0, 200)}`);
      await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the SQL Server definition's tab");
      await rightClick(await waitFor(() => inMs("big_orders"), "the SQL Server view"));
      await click(await waitFor(() => menuItem("Definition…"), "Definition of the SQL Server view"), "view definition on SQL Server");
      const msViewRefusal = await waitFor(() => {
        const dialog = tableDialog("definition");
        return dialog && !dialog.querySelector("[data-definition]") && dialog.textContent.includes("VIEW DEFINITION") && dialog.textContent.replace(/\s+/g, " ").trim();
      }, "the SQL Server view's text refused", 15000);
      await stage("sqlserver-definition", { msDefinition, msDefinitionSource, msViewRefusal });
      await key("Escape");
      await waitFor(() => !tableDialog(), "the SQL Server view's definition closed");

      // A query tab on the database, from its menu: T-SQL runs batch by batch, split at GO,
      // and what the server printed sits beside the batch that printed it.
      await rightClick(inMs("puricat_e2e"));
      await click(await waitFor(() => menuItem("New query"), "New query of the SQL Server database"), "new query on SQL Server");
      await waitFor(() => frontTab()?.title.includes("Shop on SQL Server") && sqlTab()?.__editor, "a SQL Server query tab", 30000);
      const msQueryTitle = frontTab().title;
      const msDatabase = () => document.querySelector(`${panelSel} select[aria-label="Database"]`)?.value;
      await waitFor(() => msDatabase() === "puricat_e2e", "the SQL Server query tab on puricat_e2e").catch(() => {
        throw new Error(`the SQL Server query tab is on ${msDatabase()}`);
      });
      const msSql = { title: msQueryTitle, database: msDatabase() };
      await runSql("-- SQL Server\nPRINT N'สวัสดีจาก T-SQL';\nSELECT code, customer, total FROM sales.orders WHERE code = 'SO-20001';\nGO\nSELECT DB_NAME() AS db, N'ไทย' AS word;");
      await waitFor(() => !sqlButton("Stop") && gridCells().includes("SO-20001"), "rows in a SQL Server query tab", 20000);
      msSql.row = gridCells();
      msSql.tabs = all(`${panelSel} [role="tab"]`).map((b) => b.textContent.replace(/\s+/g, " ").trim());
      msSql.summary = document.querySelector(`${panelSel} [data-sql-summary]`)?.textContent.trim();
      if (msSql.row.join() !== "SO-20001,สมชาย ใจดี,1250.00") throw new Error(`the first batch's row: ${msSql.row}`);
      await click(all(`${panelSel} [role="tab"]`).find((b) => b.textContent.trim().startsWith("Result 2")), "the second batch's result");
      await waitFor(() => gridCells().join() === "puricat_e2e,ไทย", "the second batch's row");
      await showMessages();
      await waitFor(() => sqlStatus() === "ok,ok", "a message for each batch", 10000);
      msSql.messages = messages();
      msSql.notices = all(`${panelSel} [data-sql-notices]`).map((n) => n.textContent);
      if (msSql.notices.join("|") !== "สวัสดีจาก T-SQL") throw new Error(`what the server printed: ${JSON.stringify(msSql.notices)}`);
      await stage("sqlserver-query", { msSql });

      // The impact guard: a batch that changes more rows than the connection allows is rolled
      // back, and can then be run without the limit. The E2E login only reads, so the rows are
      // its own, in a temporary table.
      // (Each with a WHERE, and nothing dropped: those are asked about before they run.)
      const pick = "UPDATE #picked SET code = code + '-x' WHERE code LIKE 'SO-%';";
      await runSql(`SELECT TOP 40 o.code INTO #picked FROM sales.orders o CROSS JOIN sales.orders a CROSS JOIN sales.orders b CROSS JOIN sales.orders c;\nGO\n${pick}`);
      await waitFor(() => !sqlButton("Stop") && sqlStatus() === "ok,blocked", "the guard on SQL Server", 20000);
      const msGuard = { blocked: messages() };
      if (!msGuard.blocked[1].text.includes("40")) throw new Error(`the blocked batch reads ${JSON.stringify(msGuard.blocked)}`);
      await stage("sqlserver-blocked", { msGuard });
      await runSql("SELECT COUNT(*) AS changed FROM #picked WHERE code LIKE '%-x';");
      await waitFor(() => !sqlButton("Stop") && scalar() === "0", "nothing kept of the blocked batch", 20000);
      await runSql(pick);
      await waitFor(() => !sqlButton("Stop") && sqlStatus() === "blocked", "the batch blocked again", 20000);
      await click(sqlButton("Run it without the limit"), "run it without the limit");
      await waitFor(() => !sqlButton("Stop") && sqlStatus() === "ok" && messages()[0].text.includes("40 rows affected"), "the batch run without the limit", 20000);
      msGuard.allowed = messages();
      await runSql("SELECT COUNT(*) AS changed FROM #picked WHERE code LIKE '%-x';");
      await waitFor(() => !sqlButton("Stop") && scalar() === "40", "the change kept", 20000);

      // A transaction the user opens is theirs: the tab says so and holds its database.
      await runSql("BEGIN TRANSACTION;\nUPDATE #picked SET code = 'tx' WHERE code LIKE 'SO-%';");
      const msBadge = await waitFor(() => document.querySelector(`${panelSel} [data-sql-transaction]`), "the transaction on SQL Server", 20000);
      const msTxn = { badge: msBadge.textContent.trim(), databaseLocked: document.querySelector(`${panelSel} select[aria-label="Database"]`).disabled };
      await runSql("ROLLBACK;\nSELECT COUNT(*) AS still_tx FROM #picked WHERE code = 'tx';");
      await waitFor(() => !sqlButton("Stop") && !document.querySelector(`${panelSel} [data-sql-transaction]`) && scalar() === "0", "the transaction rolled back", 20000);
      msTxn.databaseLockedAfter = document.querySelector(`${panelSel} select[aria-label="Database"]`).disabled;
      if (!msTxn.databaseLocked || msTxn.databaseLockedAfter) throw new Error(`the transaction on SQL Server: ${JSON.stringify(msTxn)}`);

      // Stop ends a long batch, and the tab runs the next one on the same connection.
      const msStop = await stopRun("WAITFOR DELAY '00:00:30';", "SQL Server");
      await runSql("SELECT 7 AS after_stop;");
      await waitFor(() => !sqlButton("Stop") && scalar() === "7", "a run after Stop (SQL Server)", 20000);
      await stage("sqlserver-more", { msGuard, msTxn, msStop });
      await click(document.querySelector('[role="tab"][aria-selected="true"] button'), "close the SQL Server query tab");
      await waitFor(() => !all('[role="tab"]').some((t) => t.title === msQueryTitle), "the SQL Server query tab to close");
    }

    // ---- duplicate + delete through context menus -----------------------------------
    await rightClick(treeRow("Demo MySQL"));
    await click(await waitFor(() => menuItem("Duplicate"), "context menu"), "duplicate");
    const copy = await waitFor(() => treeRow("Demo MySQL copy"), "duplicated connection");
    // The first menu's "Delete…" belongs to the original: wait until no menu is open.
    await waitFor(() => all('[role="menu"]').every((m) => m.dataset.state === "closed"), "first context menu to close");
    // A script saved for the copy goes with it, and the dialog says so.
    const copyId = (await invoke("list_connections")).find((c) => c.name === "Demo MySQL copy").id;
    await invoke("create_script", { id: copyId, name: "left behind", sql: "SELECT 1" });
    await rightClick(copy);
    await click(await waitFor(() => menuItem("Delete…"), "context menu of the copy"), "delete");
    await waitFor(() => document.querySelector('[role="alertdialog"]'), "confirm dialog");
    const deleteText = document.querySelector('[role="alertdialog"]').textContent.replace(/\s+/g, " ").trim();
    if (!deleteText.includes("Demo MySQL copy")) throw new Error(`the delete dialog is not about the copy: ${deleteText}`);
    const scriptsNamed = (await waitFor(() => document.querySelector("[data-delete-scripts]"), "the scripts that go with it")).textContent.trim();
    await stage("delete-confirm", { text: deleteText, scriptsNamed });
    await click(exact('[role="alertdialog"] button', "Delete connection"), "confirm delete");
    await waitFor(() => !treeRow("Demo MySQL copy"), "connection removed");
    const scriptsLeft = (await invoke("list_scripts", { id: copyId })).length;
    if (scriptsLeft !== 0) throw new Error(`${scriptsLeft} script(s) outlived their connection`);

    // ---- command palette: dark theme, then Thai -------------------------------------
    const palette = async (query) => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", metaKey: true, bubbles: true }));
      const input = await waitFor(() => document.querySelector("[cmdk-input]"), "palette");
      await type(input, query);
      await sleep(150);
      const item = document.querySelector('[cmdk-item][data-selected="true"]');
      const label = item?.textContent.trim();
      await click(item, `palette item for ${query}`);
      await waitFor(() => !document.querySelector("[cmdk-input]"), "palette to close");
      return label;
    };
    // The filter bar is looked at in both themes and both languages: put it in front, in use.
    await click(all('[role="tablist"] [role="tab"]').find((x) => x.textContent.includes("orders") && x.textContent.includes("Demo Postgr")), "postgres orders tab");
    await click(await waitFor(() => document.querySelector(`${panelSel} [data-filter-toggle]`), "filter button"), "filter button");
    await waitFor(filterBar, "filter bar");
    await condition(0, "status", "contains", "pend");
    await click(panelButton("Apply"), "apply");
    await waitFor(() => filterCount() === "1" && columnCells(STATUS).every((v) => v === "Pending"), "filter in front");
    await click(panelButton("Add condition"), "a second, unwritten condition");
    const darkItem = await palette("dark theme");
    await waitFor(() => document.documentElement.dataset.theme === "dark", "dark theme");
    await stage("dark", { ran: darkItem, bg: getComputedStyle(document.body).backgroundColor });
    const thaiItem = await palette("language");
    await waitFor(() => document.documentElement.lang === "th", "thai");
    const thaiFilter = {
      button: document.querySelector(`${panelSel} [data-filter-toggle]`).textContent.trim(),
      labels: all(`${panelSel} [data-filter-row] > span`).map((x) => x.textContent.trim()),
      conditions: [...filterRows()[0].querySelectorAll("select")[1].options].map((o) => o.textContent.trim()),
      note: document.querySelector(`${panelSel} [data-filter-note]`).textContent.trim(),
      buttons: all(`${panelSel} [data-filter-bar] button`).map((b) => b.textContent.trim()).filter(Boolean),
    };
    if (!footer().includes("ใช้อยู่ 1 เงื่อนไข")) throw new Error(`the footer does not show the filter in Thai: ${footer()}`);
    await stage("thai-dark", { ran: thaiItem, footer: footer(), thaiFilter });
    // The query tab in Thai and dark: the mark in the margin and the saved scripts.
    await click(tabNamed("Query 1"), "first query tab");
    await waitFor(() => sqlTitle() === "Query 1", "query tab in front");
    sqlEditor().setValue("SELECT 1 AS one;\n\n-- สอง\nSELECT 2 AS two;\nSELECT 3");
    cursorTo(4, 5);
    await waitFor(() => markedLines() === "4", "mark in the margin");
    await click(scriptsToggle(), "saved scripts");
    const thaiScripts = (await waitFor(() => document.querySelector("[data-sql-scripts][data-state=open] [data-script-empty]"), "empty list in Thai")).parentElement.parentElement.textContent.replace(/\s+/g, " ").trim();
    await stage("thai-dark-sql", { thaiScripts, save: saveButton().getAttribute("aria-label") });
    await closeScripts();
    // The SQLite connection form in Thai and dark.
    await rightClick(treeRow("Demo SQLite"));
    await click(await waitFor(() => menuItem("แก้ไข…"), "context menu in Thai"), "edit the sqlite connection");
    await waitFor(() => document.querySelector('[role="dialog"] [data-sqlite-file]')?.value === "__WORK__/demo.sqlite", "the sqlite form in Thai");
    const thaiSqlite = {
      labels: all('[role="dialog"] label > span:first-child').map((x) => x.textContent.replace(/\s+/g, " ").trim()),
      buttons: all('[role="dialog"] button').map((b) => b.textContent.replace(/\s+/g, " ").trim()).filter(Boolean),
      readOnly: document.querySelector('[role="dialog"] [role="switch"]').getAttribute("aria-checked"),
    };
    if (!thaiSqlite.labels.includes("ไฟล์ฐานข้อมูล") || !thaiSqlite.buttons.includes("เลือกไฟล์…")) throw new Error(`the SQLite form is not in Thai: ${JSON.stringify(thaiSqlite)}`);
    await stage("thai-dark-sqlite", { thaiSqlite });
    await click(exact('[role="dialog"] button', "ยกเลิก"), "cancel the form");
    await waitFor(() => !dialog(), "dialog to close");
    await palette("ธีมสว่าง");
    await waitFor(() => document.documentElement.dataset.theme === "light", "light theme");
    await click(all('[role="tab"]')[0], "welcome tab");
    await stage("thai-light-welcome", { heading: document.querySelector('[role="tabpanel"]:not([hidden]) h1')?.textContent });

    // ---- what was persisted ----------------------------------------------------------
    const saved = await invoke("list_connections");
    const settings = await invoke("get_settings");
    log.push({
      stage: "persisted",
      connections: saved.map((c) => ({ name: c.name, engine: c.engine, environment: c.environment, hasPassword: c.hasPassword, used: c.lastUsedAt !== null })),
      profileKeys: Object.keys(saved[0] ?? {}).sort(),
      ui: JSON.parse(settings.ui),
      restoredTabs: JSON.parse(settings.workspace).tabs.map((t) => t.kind === "table" ? t.table.name : t.kind),
    });
    if (previousClipboard !== null) await invoke("plugin:clipboard-manager|write_text", { text: previousClipboard });
    if (problems.length > 0) throw new Error(`the page reported ${problems.length} problem(s); see "problems" in the report`);
    await report("done");
  } catch (e) {
    // What the dialog and the side bar said when it failed: a wait that timed out says only what it waited for.
    const text = (sel) => document.querySelector(sel)?.innerText.replace(/\s+/g, " ").trim().slice(0, 600);
    await report("FAILED", { error: `${e?.message ?? e}\n${e?.stack ?? ""}`, where: text('[role="dialog"]'), tree: text('[role="tree"]') });
  }
})();
