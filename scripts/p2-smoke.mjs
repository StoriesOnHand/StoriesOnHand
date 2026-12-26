// Run from repo root with playwright installed. No server or external network.
import { chromium } from "playwright";
import { readFile } from "node:fs/promises";
const launch = {};
if (process.env.SERVERLESS) {
  const { default: c } = await import("@sparticuz/chromium");
  Object.assign(launch, {
    args: c.args,
    executablePath: await c.executablePath(),
  });
}
const browser = await chromium.launch(launch);
try {
  const page = await browser.newPage({
    timezoneId: "America/Chicago",
    viewport: { width: 320, height: 700 },
  });
  page.on("pageerror", (err) => {
    console.error(err.stack);
    process.exitCode = 1;
  });
  await page.route("**/*", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/") return route.fulfill({ path: "assets/index.html" });
    if (path === "/assets/app.js")
      return route.fulfill({
        contentType: "application/javascript",
        body: (await readFile("assets/app.js", "utf8")).replace(
          "\ninitialize();",
          "\n",
        ),
      });
    if (path === "/brand-assets/stories-icon.png")
      return route.fulfill({ path: "assets/stories-icon.png" });
    if (path.startsWith("/assets/"))
      return route.fulfill({ path: path.slice(1) }).catch(() => route.abort());
    return route.abort();
  });
  await page.goto("http://localhost/");
  const check = async (name, fn, arg) => {
    const [ok, ...details] = await page.evaluate(fn, arg);
    console.log(ok ? "PASS" : "FAIL", name, ...details);
    if (!ok) process.exitCode = 1;
  };
  await page.evaluate(() => {
    Object.assign(state, {
      user: { name: "Test", admin: true },
      view: "notifications",
      kind: "comic",
    });
    document.body.classList.add("cine");
    $("#application").hidden = false;
    $("#account-button").textContent = "T";
    window.main = $("#main");
    window.pause = (ms) => new Promise((r) => setTimeout(r, ms));
    api = async () => ({
      items: [],
      total: 0,
      visibleKinds: ["movie", "tv", "comic"],
    });
  });
  for (const [width, height] of [[1440, 780], [761, 420], [760, 420], [390, 740], [320, 420]]) {
    await page.setViewportSize({ width, height });
    await check(`poster ownership ${width}`, () => {
      const fixture = document.createElement('div');
      fixture.style.cssText = 'position:fixed;top:0;left:0;width:108px;z-index:5000';
      document.body.append(fixture);
      const checks = [];
      try {
        for (const [id, availability, label] of [[9101,'available','In library'], [9102,'partial','Partly in library'], [9103,'missing','']]) {
          fixture.innerHTML = window.card({catalogId:id, title:'Example', kind:'tv', inLibrary:!!label, availability, requestedGlobally:true});
          const poster = fixture.querySelector('.poster');
          const badge = poster.querySelector('.poster-ownership');
          if (!label || !badge) { checks.push(!label && !badge); continue; }
          const b = badge.getBoundingClientRect(), box = poster.getBoundingClientRect();
          checks.push(badge.innerText.trim() === label && b.width > 0 && b.height > 0 &&
            b.left >= box.left && b.right <= box.right && b.top >= box.top && b.bottom <= box.bottom &&
            badge.scrollWidth <= badge.clientWidth && !fixture.querySelector('.hx-tile-request'));
        }
        return [checks.every(Boolean), checks];
      } finally {
        fixture.remove();
        for (const id of [9101,9102,9103]) state.cards.delete(id);
      }
    });
    await check(`request dialog ${width}`, async () => {
      const saved = api;
      const dialog = $("#detail-dialog");
      try {
        api = async () => ({ kind: "movie", canConfigure: true, item: { title: "Example" },
          profiles: [{ id: 1, name: "4K Balanced" }], folders: [{ id: 1, name: "Movies" }],
          variants: [{ id: "hd", name: "HD" }, { id: "sd", name: "SD" }], editions: [{ id: "extended", name: "Extended" }] });
        await openRequestSheet(97);
        await pause(400);
        const box = dialog.getBoundingClientRect();
        const reachable = (selector) => {
          const el = dialog.querySelector(selector);
          el.scrollIntoView({ block: "center", behavior: "instant" });
          const r = el.getBoundingClientRect();
          return el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
        };
        const controls = [".close-dialog", "select[name=profileId]", "select[name=folderId]", ".rs-confirm"].map(reachable);
        return [box.top >= 0 && box.left >= 0 && box.bottom <= innerHeight && box.right <= innerWidth && controls.every(Boolean), box.top, box.bottom, controls];
      } finally {
        dialog.close();
        api = saved;
      }
    });
  }
  await page.setViewportSize({ width: 320, height: 700 });
  await check("02 breadcrumb", () => [
    navBreadcrumb().includes("Notifications"),
    navBreadcrumb(),
  ]);
  await page.click("#account-button", { timeout: 2000 });
  await page.keyboard.press("Escape");
  await check("03 account", () => [
    $("#account-menu").hidden && document.activeElement.id === "account-button",
  ]);
  await page.evaluate(() => {
    main.innerHTML =
      '<details class="request-menu" open><summary>More</summary></details>';
  });
  await page.keyboard.press("Escape");
  await check("03 row closed", () => [!$("details.request-menu").open]);
  await check("06 status", () => {
    const values = [
      "Waiting for administrator approval.",
      "This request was declined by an administrator.",
      "Waiting for a confirmed release date in US.",
      "Waiting for a match",
      "Trying another copy",
    ].map((message, i) =>
      requestStatusCopy({
        message,
        state: ["pending", "declined", "unreleased", "waiting", "retrying"][i],
      }),
    );
    return [values.every((x) => !x), values];
  });
  await check("07 empty", () => [
    libraryTableContents({ items: [] }).toLowerCase().includes("no comics yet"),
  ]);
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 700 });
    await check("11 filters " + width, async () => {
      state.view = "library";
      await renderLibrary(main, state.renderId);
      const rail = $(".hx-library .hx-rail");
      return [
        rail.scrollWidth <= rail.clientWidth &&
          rail.querySelector("select").offsetHeight >= 44 &&
          !rail.querySelector(".hx-opt").offsetHeight,
        rail.scrollWidth,
        rail.clientWidth,
        rail.querySelector("select").offsetHeight,
        rail.querySelector(".hx-opt").offsetHeight,
      ];
    });
    await check("10 values", async () => {
      main.innerHTML =
        '<div class="settings-body"><section class="setup-panel"><h2>Language</h2><select><option>English</option><option>French</option></select></section></div>';
      await pause(100);
      const a = $("summary").innerText;
      const s = $("main select");
      s.selectedIndex = 1;
      s.dispatchEvent(new Event("change", { bubbles: true }));
      await pause(80);
      return [
        a.includes("English") && $("summary").innerText.includes("French"),
        a,
        $("summary").innerText,
      ];
    });
  }
  for (const width of [320, 760, 761, 768, 820, 900, 901, 1024, 1040, 1041, 1440]) {
    await page.setViewportSize({ width, height: 700 });
    await check(`12 queue ${width}`, () => {
      const el = $(".cine-queue-label");
      el.textContent = "1 active";
      const button = $("#cine-queue");
      const r = button.getBoundingClientRect();
      return [el.offsetWidth > 0 && r.width >= 44 && r.height >= 44 &&
        button.contains(document.elementFromPoint(r.left + 4, r.top + r.height / 2)) &&
        document.documentElement.scrollWidth <= innerWidth, r.width, r.height, el.offsetWidth];
    });
  }
  await page.setViewportSize({ width: 320, height: 700 });
  await check("15 counts", () => {
    state.view = "search";
    SohSearchPage.mount(main, state.renderId);
    return [
      !$(".sx-count-badge"),
      document.querySelectorAll(".sx-count-badge").length,
    ];
  });
  await page.setViewportSize({ width: 768, height: 900 });
  await check("08 shelf", () => {
    document.body.classList.add("cine-view-home");
    main.innerHTML =
      '<section class="row-section"><div class="carousel"><button class="carousel-arrow" data-carousel-direction="-1"></button><button class="carousel-arrow" data-carousel-direction="1"></button><div class="card-row">' +
      Array.from({ length: 6 }, (_, i) =>
        card({ catalogId: i + 1, title: "Sample", kind: "movie" }),
      ).join("") +
      "</div></div></section>";
    const w = $(".card-row").firstElementChild.offsetWidth;
    return [
      getComputedStyle($(".carousel")).gridTemplateColumns.split(" ").length ===
        4 && w >= 150,
      w,
    ];
  });
  for (const id of [null, 23])
    await check(
      "04 sheet " + id,
      async (id) => {
        api = async (path) => {
          if (path.includes("/catalog/")) await pause(800);
          return {
            kind: "tv",
            canConfigure: true,
            item: { title: "Example" },
            items: [{ number: 1, episodeCount: 2, name: "One" }],
          };
        };

        openRequestSheet(88, id);
        await pause(150);
        const ready = !!$(".rs-form");
        const gated = $(".rs-confirm")?.disabled;
        await pause(850);
        const ok =
          $(".rs-confirm")?.disabled === false &&
          (id !== null || $("[name=requestedSeason]")?.checked);
        $("#detail-dialog").close();
        await pause(40);
        return [!!(ready && gated && ok), { ready, gated, ok }];
      },
      id,
    );
  for (const id of [null, 23]) {
    await page.evaluate((id) => {
      window.reads = [];
      state.cards.set(91, { title: "Fixture", kind: "movie" });
      api = async (path) => {
        reads.push(path);
        await pause(450);
        return { kind: "movie", canConfigure: true };
      };
      const action = document.createElement("button");
      action.dataset.requestOptions = "91";
      if (id) action.dataset.requestIdentity = String(id);
      action.textContent = "Request";
      main.replaceChildren(action);
    }, id);
    await page.locator("main [data-request-options]").click({ timeout: 2000 });
    await check(
      "04 pending choices " + id,
      async (id) => {
        const early =
          $(".rs-head h2")?.textContent === "Fixture" &&
          !!$(".request-sheet[aria-busy]");
        await pause(550);
        const ready = $(".rs-confirm")?.disabled === false;
        $("#detail-dialog").close();
        await pause(50);
        return [
          early &&
            ready &&
            reads.length === 1 &&
            reads[0] ===
              (id
                ? "/api/requests/23/options"
                : "/api/request-options?catalogId=91"),
          reads,
          early,
          ready,
        ];
      },
      id,
    );
  }
  await (await import("./p2-views.mjs")).views(page, check);
  await check('18 failed search cover', async () => {
    main.innerHTML = SOHSearch.posterMarkup({title:'Spider',cover:'https://fixture.invalid/broken'});
    const img = main.querySelector('img');
    img.dispatchEvent(new Event('error'));
    return [!main.querySelector('img') && main.innerText.trim()==='S',main.innerHTML];
  });
  await check('Bulk library canonical route', async () => {
    api=async()=>({groups:[],moveFolders:[]});
    history.pushState(null,'',navHref('library-tools'));
    readLocation();
    await pause(100);
    return [location.pathname==='/library-tools' && !!$('#library-tools-root'),location.href,main.innerText.slice(0,60)];
  });
  await page.setViewportSize({width:320,height:640});
  await check('19 help touch links', () => {
    main.innerHTML='<section class="help-article"><p>See <a href="/">guide</a> here</p></section>';
    const {width,height}=main.querySelector('a').getBoundingClientRect();
    return [height>=44&&width>=44,height,width];
  });
  for (const width of [320,390]) {
    await page.setViewportSize({width,height:width===320?640:844});
    await page.evaluate(() => {
      state.view='requests';
      // Static fixture data, rendered by the same escaping helpers as the list.
      main.innerHTML='<div id="request-results"><div class="request-list">'+
        Array.from({length:8},(_,id)=>requestCard({id,kind:'movie',title:'Example',state:'pending'},new Set())).join('')+
        '</div>'+requestPagination({page:2,total:52,totalPages:5,hasMore:true,perPage:12})+'</div>';
      scrollTo({top:document.body.scrollHeight,behavior:'instant'});
    });
    await page.locator('.request-menu summary').last().click({timeout:2000});
    await check('Last More fits '+width,async()=>{
      await pause(250);
      const panel=$('.request-menu[open] > div');
      const {left,right}=panel.getBoundingClientRect();
      const hit=[...panel.querySelectorAll('button')].every(button=>{
        const r=button.getBoundingClientRect();
        return button.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));
      });
      return [hit&&left>=0&&right<=innerWidth,left,right,hit];
    });
  }
  await page.setViewportSize({width:1440,height:900});
  await check('20 book footer follows release', async () => {
    const item={title:'Test Book',kind:'book',catalogId:901,destination:'Books',description:'Short synopsis.',year:2011};
    state.cards.set(901,item);
    state.downloadsEnabled=true;
    api=async()=>({item,requestLanguage:{language:'English'},release:{status:{state:'released',date:'2011-01-01'}}});
    await showDetails(901);
    await pause(300);
    const gap=$('.hx-detail').getBoundingClientRect().bottom-$('.detail-release').getBoundingClientRect().bottom;
    return [gap>=0&&gap<=64 && $('.hx-facts').innerText.includes('English') && !$('.detail-destination')?.offsetHeight,gap];
  });
  await page.keyboard.press('Escape');
  for (const width of [320, 390, 768]) {
    await page.setViewportSize({width, height: 700});
    await page.evaluate(async () => {
      state.view = 'settings';
      // Static fixture shell only; the real component renders the profile data.
      main.innerHTML = '<div class="settings-body"><div id="profilarr-mount"></div></div>';
      const profiles = Array.from({length: 10}, (_, id) => ({
        id: id + 1, name: `[Anime] Remux-1080p ${id}`, application: 'sonarr',
        description: 'Anime quality profile with SDTV, DVD, HDTV 720p, WEB 1080p and Bluray Remux 1080p.',
        formatCount: 31, cutoff: 'Remux 1080p', revision: '246d7a82c141',
      }));
      api = async () => ({profiles, profile: profiles.at(-1), database: {revision: 'test', lastSyncAt: 1735689600},
        lastRun: {mode: 'apply', status: 'done', finished: 1735689660}});
      await ProfilarrUI.mount($('#profilarr-mount'));
    });
    const panel = page.locator('#profilarr-mount > details');
    await panel.waitFor({state:'attached', timeout:3000});
    if (width <= 760) await panel.locator(':scope > summary').click({timeout: 3000});
    await check(`Profilarr dates ${width}`, () => {
      const text = $('#profilarr-mount').textContent;
      return [['synced ', 'Last import: apply · done · '].every((prefix, i) =>
        text.includes(prefix + humanClock.format(new Date((1735689600 + 60*i)*1000))))];
    });
    await check(`Profilarr controls ${width}`, () => {
      const list = $('[data-pl="profile-open"]').closest('.pl-scroll');
      const buttons = [...list.querySelectorAll('.pl-actions button')];
      const fits = buttons.every(b => {
        const text = document.createRange();
        text.selectNodeContents(b);
        return b.offsetWidth >= 44 && b.offsetHeight >= 44 && text.getClientRects().length === 1 && b.scrollWidth <= b.clientWidth;
      });
      const last = buttons.at(-1);
      last.scrollIntoView({block: 'center', behavior: 'instant'});
      const r = last.getBoundingClientRect();
      const hit = last.contains(document.elementFromPoint(r.x+r.width/2, r.y+r.height/2));
      return [buttons.length === 20 && fits && hit && list.scrollTop > 0 && list.scrollWidth <= list.clientWidth,
        buttons[0].offsetWidth, buttons[0].offsetHeight, list.scrollTop, hit];
    });
    await page.locator('[data-pl=profile-open]').last().click({timeout:3000});
    await page.locator('[data-pl=profile-close]').waitFor({state:'attached', timeout:3000});
    await check(`Profilarr editor stays expanded ${width}`, async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return [$('#profilarr-mount > details').open && $('[data-pl=profile-close]').offsetHeight > 0];
    });
  }
} finally {
  await browser.close();
}
