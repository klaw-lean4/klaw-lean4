import { expect, test, type Page } from "@playwright/test";

/**
 * 프론트엔드 뷰포트 자동 검증 (#528 N5).
 *
 * 검사하는 것:
 *  1. 데스크톱(1440×900·1280×800)·모바일(390×844)에서 다섯 탭이 모두 가로로 잘리지 않고 그려진다.
 *     - 문서에 가로 스크롤이 생기지 않는다.
 *     - 뷰포트 밖으로 나간 요소가 없다. 단, 다이어그램처럼 `overflow-x: auto` 로 감싼
 *       컨테이너 안의 내용은 스크롤해서 볼 수 있으므로 정상으로 본다.
 *     - 하단 도크는 다섯 탭이 스크롤 없이 한 번에 보인다(모바일에서 잘리던 문제).
 *  2. 콘솔 오류와 처리되지 않은 예외가 없다.
 *  3. klaw-serve 백엔드가 없을 때 오프라인 스냅샷으로 폴백한다.
 *  4. Obsidian 테마에서도 위 조건이 유지된다.
 *
 * 실행 환경에 기대지 않도록 두 가지를 고정한다.
 *  - 외부 웹폰트 CDN(jsdelivr·Google Fonts)은 빈 CSS 로 대체한다. 네트워크가 막혀 있으면
 *    폰트 요청 실패가 콘솔 오류로 잡혀 레이아웃 검사가 흔들린다.
 *  - `/v1/**` 요청은 항상 끊는다. 살아 있는 백엔드가 있으면 실시간 데이터가 들어와
 *    스냅샷 폴백 경로를 검사하지 못한다. 이때 브라우저가 남기는 리소스 오류
 *    (`Failed to load resource …`)는 폴백이 지나가는 정상 경로이므로 앱 오류로 세지 않는다.
 */

const DOCK_SELECTOR = 'nav[aria-label="주 탐색 도크"]';

const EXTERNAL_STYLES = /^https?:\/\/(cdn\.jsdelivr\.net|fonts\.googleapis\.com|fonts\.gstatic\.com)\//;

/** 탭 라벨은 도크 버튼의 `aria-label` 과 같고, 그 탭이 그려지면 화면에 있어야 하는 문구를 함께 둔다. */
const TABS = [
  { label: "특정 법률 중점 검토", expect: "약사법" },
  { label: "원격 워커 · GPU 배치", expect: "원격 워커 노드 및 유휴 VRAM 게이트" },
  { label: "2-Plane · Lean 4 인증서", expect: "2-Plane 검증 파이프라인 흐름도" },
  { label: "코퍼스 · 발견 탐색", expect: "코퍼스 검증 발견 탐색" },
  { label: "성능 · 메트릭", expect: "실시간 서빙 · 캐시 · 코프로세스 풀 텔레메트리" },
] as const;

type ConsoleLog = { errors: string[]; pageErrors: string[] };

/** 오프라인 폴백이 지나가는 `/v1/**` 실패와, 테스트가 막은 외부 웹폰트 실패만 정상으로 본다. */
function isExpectedResourceError(message: { text: () => string; location: () => { url: string } }) {
  if (!message.text().startsWith("Failed to load resource")) return false;
  const url = message.location().url;
  return url.includes("/v1/") || EXTERNAL_STYLES.test(url);
}

function watchConsole(page: Page): ConsoleLog {
  const log: ConsoleLog = { errors: [], pageErrors: [] };
  page.on("console", (message) => {
    if (message.type() !== "error") return;
    if (isExpectedResourceError(message)) return;
    log.errors.push(`${message.text()} (${message.location().url})`);
  });
  page.on("pageerror", (error) => log.pageErrors.push(error.message));
  return log;
}

async function openPortal(page: Page) {
  await page.goto("/", { waitUntil: "domcontentloaded" });
  const dock = page.locator(DOCK_SELECTOR);
  await expect(dock).toBeVisible();
  await expect(dock.getByRole("button")).toHaveCount(TABS.length);
  await expect(page.locator("header")).toContainText("스냅샷");
}

async function selectTab(page: Page, label: string) {
  const button = page.locator(DOCK_SELECTOR).getByRole("button", { name: label, exact: true });
  await button.click();
  await expect(button).toHaveAttribute("aria-current", "page");
  await page.waitForTimeout(400); // 탭 전환 전이(≈280ms)가 끝난 뒤 좌표를 잰다
}

type LayoutReport = {
  viewportWidth: number;
  documentScrollWidth: number;
  clipped: string[];
};

async function layoutReport(page: Page): Promise<LayoutReport> {
  return page.evaluate(() => {
    const viewportWidth = document.documentElement.clientWidth;

    const describe = (element: Element) => {
      const className =
        typeof element.className === "string" && element.className.trim()
          ? `.${element.className.trim().split(/\s+/).slice(0, 3).join(".")}`
          : "";
      const text = (element.textContent ?? "").replace(/\s+/g, " ").trim().slice(0, 40);
      return `${element.tagName.toLowerCase()}${className}${text ? ` «${text}»` : ""}`;
    };

    const scrollsHorizontally = (element: Element) => {
      const { overflowX } = getComputedStyle(element);
      const scrollable = overflowX === "auto" || overflowX === "scroll";
      return scrollable && element.scrollWidth > element.clientWidth + 1;
    };

    // 스크롤해서 볼 수 있는 컨테이너(다이어그램 SVG 등) 안의 내용은 잘린 것으로 보지 않는다.
    const insideScrollArea = (element: Element) => {
      for (let node = element.parentElement; node && node !== document.body; node = node.parentElement) {
        if (!scrollsHorizontally(node)) continue;
        const rect = node.getBoundingClientRect();
        if (rect.left >= -1 && rect.right <= viewportWidth + 1) return true;
      }
      return false;
    };

    const clipped: string[] = [];
    for (const element of Array.from(document.querySelectorAll("body *"))) {
      const style = getComputedStyle(element);
      if (style.display === "none" || style.visibility === "hidden") continue;
      if (element.classList.contains("nr-ambient-aura")) continue; // 장식용 고정 배경
      const rect = element.getBoundingClientRect();
      if (rect.width === 0 && rect.height === 0) continue;
      if (rect.left >= -1 && rect.right <= viewportWidth + 1) continue;
      if (insideScrollArea(element)) continue;
      const label = describe(element);
      if (!clipped.includes(label)) clipped.push(label);
      if (clipped.length >= 10) break;
    }

    return {
      viewportWidth,
      documentScrollWidth: document.documentElement.scrollWidth,
      clipped,
    };
  });
}

async function expectNoHorizontalOverflow(page: Page, where: string) {
  const report = await layoutReport(page);
  expect(report.clipped, `${where}: ${report.viewportWidth}px 뷰포트 밖으로 잘린 요소`).toEqual([]);
  expect(report.documentScrollWidth, `${where}: 문서에 가로 스크롤이 생겼다`).toBeLessThanOrEqual(
    report.viewportWidth + 1,
  );
}

async function expectDockFits(page: Page) {
  const dock = page.locator(DOCK_SELECTOR);
  const metrics = await dock.evaluate((element) => ({
    scrollWidth: element.scrollWidth,
    clientWidth: element.clientWidth,
  }));
  expect(metrics.scrollWidth, "도크가 가로로 스크롤돼 탭 일부가 숨는다").toBeLessThanOrEqual(
    metrics.clientWidth + 1,
  );

  const viewportWidth = page.viewportSize()?.width ?? 0;
  for (const { label } of TABS) {
    const box = await dock.getByRole("button", { name: label, exact: true }).boundingBox();
    expect(box, `${label} 탭이 그려지지 않았다`).not.toBeNull();
    expect(box!.x, `${label} 탭이 화면 왼쪽 밖으로 나갔다`).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width, `${label} 탭이 화면 오른쪽 밖으로 나갔다`).toBeLessThanOrEqual(
      viewportWidth + 1,
    );
    if (viewportWidth < 640) {
      // 손가락으로 누르는 폭에서는 터치 영역을 40px 이상으로 유지한다.
      expect(box!.height, `${label} 탭의 터치 영역이 너무 낮다`).toBeGreaterThanOrEqual(40);
    }
  }
}

test.beforeEach(async ({ context }) => {
  await context.route(EXTERNAL_STYLES, (route) =>
    route.fulfill({ status: 200, contentType: "text/css", body: "/* external webfonts blocked by tests */" }),
  );
  await context.route("**/v1/**", (route) => route.abort());
});

test.describe("포털 탭 레이아웃", () => {
  for (const tab of TABS) {
    test(`"${tab.label}" 탭이 가로 오버플로·콘솔 오류 없이 그려진다`, async ({ page }) => {
      const log = watchConsole(page);
      await openPortal(page);
      await selectTab(page, tab.label);
      await expect(page.locator("main")).toContainText(tab.expect);
      await expectNoHorizontalOverflow(page, tab.label);
      await expectDockFits(page);
      expect(log.pageErrors, "처리되지 않은 예외").toEqual([]);
      expect(log.errors, "앱이 남긴 콘솔 오류").toEqual([]);
    });
  }

  test("법령 검토 탭의 다이어그램이 스크롤 가능한 상태로 그려진다", async ({ page }) => {
    await openPortal(page);
    const diagram = page.getByRole("img", { name: "법령 참조 및 영향 관계 다이어그램" });
    await expect(diagram).toBeVisible();
    const box = await diagram.boundingBox();
    expect(box?.height ?? 0).toBeGreaterThan(80);
  });
});

test.describe("오프라인 스냅샷 폴백", () => {
  test("klaw-serve 가 없어도 스냅샷 데이터로 화면이 채워진다", async ({ page }) => {
    const log = watchConsole(page);
    await openPortal(page);

    await expect(page.locator("header")).toContainText("오프라인 스냅샷 모드");
    await expect(page.locator("main")).toContainText("약사법");
    await expect(page.locator("main")).toContainText("law:001872");

    await selectTab(page, "성능 · 메트릭");
    await expect(page.locator("main")).toContainText("4,218"); // 스냅샷 requests_total
    await expect(page.locator("main")).toContainText("엔드포인트별 평균 응답 지연");

    expect(log.pageErrors, "처리되지 않은 예외").toEqual([]);
    expect(log.errors, "앱이 남긴 콘솔 오류").toEqual([]);
  });
});

test.describe("테마", () => {
  test("Obsidian 테마에서도 가로 오버플로·콘솔 오류가 없다", async ({ page }) => {
    const log = watchConsole(page);
    await openPortal(page);

    await page.getByRole("button", { name: /다크 모드로 전환/ }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "obsidian");
    await page.waitForTimeout(400);

    await expectNoHorizontalOverflow(page, "Obsidian 테마");
    await expectDockFits(page);
    expect(log.pageErrors, "처리되지 않은 예외").toEqual([]);
    expect(log.errors, "앱이 남긴 콘솔 오류").toEqual([]);
  });
});
