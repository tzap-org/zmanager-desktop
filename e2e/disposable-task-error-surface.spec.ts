import { expect, test } from "@playwright/test";

test("failed Disposable Task keeps task content as the designated scroll owner", async ({ page }) => {
  await page.setViewportSize({ width: 760, height: 540 });
  await page.goto(
    "/?surface=disposable-task&jobId=e2e-failed-task&kind=zipExtract&status=failed&createdAt=2026-08-11T00%3A00%3A00Z",
  );

  const taskContent = page.locator("[data-task-content]");
  await expect(taskContent).toBeVisible();
  await expect(
    taskContent.locator("div[role=alert]").filter({ hasText: "Task failed" }),
  ).toBeVisible();

  const layout = await page.evaluate(() => {
    const content = document.querySelector<HTMLElement>("[data-task-content]");
    const surface = document.querySelector<HTMLElement>("main");
    if (!content || !surface) {
      throw new Error("Disposable Task surface markers are missing.");
    }

    const scrollOwners = Array.from(document.querySelectorAll<HTMLElement>("*"))
      .filter((element) => {
        const style = window.getComputedStyle(element);
        return (
          (style.overflowY === "auto" || style.overflowY === "scroll") &&
          element.scrollHeight > element.clientHeight + 2
        );
      })
      .map((element) => element.dataset.taskContent !== undefined ? "task-content" : element.tagName.toLowerCase());

    return {
      viewportHeight: window.innerHeight,
      documentHeight: Math.max(document.documentElement.scrollHeight, document.body.scrollHeight),
      surfaceHeight: surface.getBoundingClientRect().height,
      surfaceScrollHeight: surface.scrollHeight,
      surfaceClientHeight: surface.clientHeight,
      contentOverflowY: window.getComputedStyle(content).overflowY,
      scrollOwners,
    };
  });

  expect(layout.surfaceHeight).toBeLessThanOrEqual(layout.viewportHeight + 2);
  expect(layout.surfaceScrollHeight).toBeLessThanOrEqual(layout.surfaceClientHeight + 2);
  expect(layout.documentHeight).toBeLessThanOrEqual(layout.viewportHeight + 2);
  expect(layout.contentOverflowY).toMatch(/auto|scroll/);
  expect(layout.scrollOwners).toEqual(["task-content"]);
});

test("short Disposable Task windows never clip the progress card", async ({ page }) => {
  // 1242x904 at DPR 2 — the compact logical window size where the progress card
  // previously absorbed all grid compression (its overflow-hidden zeroed the
  // automatic minimum size) and clipped the metric tiles.
  await page.setViewportSize({ width: 621, height: 452 });
  await page.goto(
    "/?surface=disposable-task&jobId=e2e-short-failed-task&kind=zipExtract&status=failed&createdAt=2026-08-11T00%3A00%3A00Z",
  );

  const taskContent = page.locator("[data-task-content]");
  await expect(taskContent).toBeVisible();

  const layout = await page.evaluate(() => {
    const card = Array.from(
      document.querySelectorAll("main > section > div"),
    ).find((element) =>
      element.textContent?.includes("Files") && element.textContent?.includes("Processed")
    );
    const content = document.querySelector<HTMLElement>("[data-task-content]");
    if (!card || !content) {
      throw new Error("Progress card markers are missing.");
    }

    const cardRect = card.getBoundingClientRect();
    const tileOverflow = Array.from(card.querySelectorAll(":scope > div:last-child > div"))
      .map((tile) => tile.getBoundingClientRect().bottom - cardRect.bottom)
      .reduce((max, value) => Math.max(max, value), 0);

    const scrollOwners = Array.from(document.querySelectorAll<HTMLElement>("*"))
      .filter((element) => {
        const style = window.getComputedStyle(element);
        return (
          (style.overflowY === "auto" || style.overflowY === "scroll") &&
          element.scrollHeight > element.clientHeight + 2
        );
      })
      .map((element) => element.dataset.taskContent !== undefined ? "task-content" : element.tagName.toLowerCase());

    return {
      cardClipped: card.scrollHeight - card.clientHeight,
      tileOverflow,
      contentOverflowY: window.getComputedStyle(content).overflowY,
      scrollOwners,
    };
  });

  expect(layout.cardClipped).toBeLessThanOrEqual(2);
  expect(layout.tileOverflow).toBeLessThanOrEqual(2);
  expect(layout.contentOverflowY).toMatch(/auto|scroll/);
  expect(layout.scrollOwners).toEqual(["task-content"]);
});

test("long Disposable Task failures expose the separate details action", async ({ page }) => {
  await page.setViewportSize({ width: 760, height: 540 });
  await page.goto(
    "/?surface=disposable-task&fixture=long-task-error&jobId=e2e-long-failed-task&kind=zipExtract&status=queued&createdAt=2026-08-11T00%3A00%3A00Z",
  );

  const taskContent = page.locator("[data-task-content]");
  await expect(taskContent).toBeVisible();
  await expect(taskContent.locator("div[role=alert]")).toContainText("Task failed");
  await expect(taskContent.getByRole("button", { name: "Show details" })).toBeVisible();
});
