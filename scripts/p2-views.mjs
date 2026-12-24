export async function views(page, check) {
  await page.setViewportSize({ width: 320, height: 700 });
  await check("16 strip", () => {
    state.view = "home";
    main.innerHTML = '<div id="cine-hero"></div>';
    dispatchEvent(
      new CustomEvent("soh-queue", {
        detail: {
          items: [
            {
              state: "queued",
              title: "An extremely long movie title on the way",
            },
          ],
        },
      }),
    );
    const a = $(".q-more"),
      b = $(".q-item");
    return [
      [a, b].every((el) => getComputedStyle(el).whiteSpace === "nowrap") &&
        a.getBoundingClientRect().right <= innerWidth &&
        b.offsetWidth > 0,
      b.offsetWidth,
      a.offsetWidth,
    ];
  });
  await check("17 wanted", async () => {
    state.view = "wanted";
    document.body.classList.remove("cine-view-home");
    api = async () => ({
      visibleKinds: ["movie", "tv"],
      total: 1,
      items: [
        {
          kind: "movie",
          title: "Example",
          jobId: 1,
          catalogId: 77,
          state: "retrying",
          message:
            "Rejected because the source file does not match the quality and release criteria for the requested movie. Another attempt is scheduled.",
        },
      ],
    });
    await render();
    await pause(80);
    const why = $(".wanted-why"),
      reason = $(".wanted-reason"),
      pill = $(".cine-wanted-main > :last-child");
    if (!why) return [false, main.innerText.slice(-180)];
    why.querySelector("summary").click();
    const r = pill.getBoundingClientRect();
    return [
      why.open &&
        why.querySelector("p").offsetHeight > 0 &&
        reason.scrollHeight > reason.clientHeight &&
        r.right <= innerWidth &&
        r.width > 0 &&
        getComputedStyle(reason).webkitLineClamp === "2",
      reason.clientHeight,
      reason.scrollHeight,
      r.right,
    ];
  });
  if (process.env.SHOTS) await page.screenshot({ path: "../wanted.png" });
  await check("05 toasts", async () => {
    const seen = [];
    refreshRequests = async () => {};
    for (const decision of ["approved", "declined"]) {
      const button = document.createElement("button");
      Object.assign(button.dataset, { requestDecision: "11", decision });
      main.append(button);
      button.click();
      await pause(20);
      seen.push($("#toast").innerText);
    }
    return [seen.join("|") === "Request approved.|Request declined.", seen];
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await check("01 + 14 times and backup actions", async () => {
    const created = Date.parse("2026-12-24T00:31:00Z") / 1000;
    api = async () => ({
      visibleKinds: ["movie", "tv"],
      items: [
        {
          created,
          name: "example.tar.gz",
          size: 1024,
          title: "Test",
          message: "Example",
        },
      ],
      settings: { intervalHours: 24, keep: 7 },
    });
    await notificationInbox(main, state.renderId);
    const n = $("time")?.textContent;
    state.view = "backups";
    await render();
    const b = $(".cine-backup-list strong")?.textContent;
    const a = $(".cine-backup-actions");
    return [
      n === b &&
        n?.includes("Dec 23, 2026, 6:31 PM CST") &&
        a.firstElementChild.offsetTop === a.lastElementChild.offsetTop,
      n,
      b,
      a?.offsetHeight,
    ];
  });
  if (process.env.SHOTS) await page.screenshot({ path: "../backups.png" });
  await check("13 alignment", () => {
    main.innerHTML =
      '<div class="default-grid" style="width:810px">' +
      ["Movies", "TV", "Anime"]
        .map(
          (k, i) =>
            `<label>${k}<span class="profile-help">${i ? "HD" : "One line<br>two lines"}</span><select data-default-profile="${k}"><option>HD</option></select></label>`,
        )
        .join("") +
      "</div>";
    const tops = [...main.querySelectorAll("select")].map((e) => e.offsetTop);
    return [new Set(tops).size === 1, tops];
  });
  await check("09 + 01 detail", async () => {
    const item = {
      kind: "tv",
      title: "Example",
      catalogId: 77,
      seasons: "1",
      year: "2027",
    };
    state.cards.set(77, item);
    api = async () => ({
      item,
      release: {
        status: {
          state: "unreleased",
          date: "2027-02-12",
          summary: "Releases 2027-02-12",
        },
      },
    });
    await showDetails(77);
    const txt = $("#detail-content").innerText;
    $("#detail-dialog").close();
    return [
      txt.includes("1 season") &&
        !txt.includes("1 seasons") &&
        txt.includes("Feb 12, 2027") &&
        !txt.includes("2027-02-12"),
      txt.slice(0, 180),
    ];
  });
}
