"""Browser test of the session page's client figures, its timeline chart and the decoder advice."""
import os
import unittest
from urllib.parse import urlsplit

from playwright.async_api import async_playwright, expect

from panel_fixture import handler, state


def client(decoded, drops, lost=0, p95=None):
    """Two half-second reports of a client at 120 frames per second."""
    return dict(reports=2, interval_ms=1000, expected=12000, lost=lost, fec_recovered=3, network_drops=0,
                rtt_ms=4.5, jitter_ms=0.6, queue_drops=0, decoded=decoded, decoder_drops=drops,
                decode_p95_ms=p95)


def timeline(behind):
    """Ten minutes of a 120 FPS stream. A client that falls behind decodes 90 frames a second
    and discards the rest over the last twenty seconds, while the network loses nothing."""
    points = []
    for second in range(1, 601):
        lagging = behind and second > 580
        sample = client(90 if lagging else 120, 30 if lagging else 0, p95=12.0 if lagging else 6.5)
        points.append(dict(t=float(second), send_fps=120.0, update_fps=118.0, video_mbps=48.0,
                           p95_ms=9.0, present_lag_p95_ms=None, client=sample))
    return points


def session(sample):
    metrics = dict(send_fps=120, video_udp_bps=48e6, update_fps=118, p95_ms=9, effective_fec_percent=20,
                   source_to_ready_p95_ms=3, ready_to_queue_p95_ms=1, queue_p95_ms=1,
                   dequeue_to_first_send_p95_ms=1, send_p95_ms=1, present_lag_p50_ms=None,
                   present_lag_p95_ms=None, client=sample, attempted=1000, sent=1000, send_errors=0,
                   waiting_for_idr=0, data_packets=10000, parity_packets=2000, wire_bytes=1)
    return dict(active=True, application="Desktop", client="mac", encoder="NVENC", windows_encoder="NVENC",
                width=2560, height=1440, fps=120, codec="Hevc", bitrate=50_000_000,
                requested_bitrate=50_000_000, bitrate_limit_mbps=0, fec_percent=20, screen="TV",
                extensions=1, metrics=metrics,
                startup=dict(total_ms=1700, negotiation_ms=200, capture_ms=1200, first_frame_ms=300),
                production=dict(skipped_before_encode=0, backpressure_idr=0, queue_drops=0, waiting_for_idr=0))


class StreamTimelineTests(unittest.IsolatedAsyncioTestCase):
    async def render(self, behind, active=True, points=None, capabilities=None, **stream):
        live = session(client(90, 30, p95=12.0) if behind else client(120, 0, p95=6.5))
        live["active"] = active
        live.update(stream)
        current = state(status="Streaming" if active else "Ready", session=live)
        current["capabilities"].update(capabilities or {})
        serve = handler(lambda: current, [])
        points = points or timeline(behind)

        async def respond(route, request=None):
            if urlsplit(route.request.url).path == "/timeline":
                return await route.fulfill(json=dict(points=points))
            return await serve(route, request)

        playwright = await async_playwright().start()
        self.addAsyncCleanup(playwright.stop)
        browser = await playwright.chromium.launch()
        self.addAsyncCleanup(browser.close)
        page = await browser.new_page(locale="ru-RU", viewport=dict(width=1440, height=2200))
        await page.route("**/*", respond)
        await page.add_init_script("localStorage.setItem('rustyshine-mode', 'manual')")
        await page.goto("http://panel.test/")
        return page

    async def test_a_client_that_falls_behind_gets_the_advice(self):
        page = await self.render(behind=True)
        chart = page.locator(".session-timeline")
        await expect(chart.get_by_role("heading", name="Последние 10 минут")).to_be_visible()
        await expect(chart.locator(".notice")).to_contain_text("Клиент не успевает декодировать видео")
        # One row per measure the stream has; the client's decode time is among them.
        await expect(chart.locator(".timeline-row")).to_have_count(7)
        await expect(chart.get_by_role("img", name="Декодировано клиентом: 90 кадров/с")).to_be_visible()
        await expect(chart.get_by_role("img", name="Выброшено клиентом: 30 кадров/с")).to_be_visible()
        # The figures of the last second, in the session's own group.
        group = page.locator(".session-group").filter(has=page.get_by_role("heading", name="Клиент"))
        await expect(group).to_contain_text("Декодировано")
        await expect(group).to_contain_text("Выброшено до показа за секунду")
        # How long the stream took to start, and where the time went.
        await expect(page.get_by_text("До первого кадра")).to_be_visible()
        await expect(page.locator("body")).to_contain_text(
            "1,7 с · согласование 0,2 с · экран и захват 1,2 с · первый кадр 0,3 с")
        # The same seconds as a table.
        await chart.locator("summary").click()
        await expect(chart.locator("tbody tr")).to_have_count(60)
        # Hovering a second shows its values and how long ago it was.
        box = await chart.locator(".timeline-row svg").first.bounding_box()
        await page.mouse.move(box["x"] + box["width"] * 0.5, box["y"] + box["height"] / 2)
        await expect(chart.locator(".timeline-axis span").nth(1)).to_have_text("−5:00")
        shot = os.environ.get("RUSTYSHINE_TIMELINE_SHOT")
        if shot:
            await chart.screenshot(path=shot)

    async def test_an_ended_session_is_summed_up_by_what_went_wrong(self):
        # Three percent of the packets lost, and latency that jumps every tenth second.
        points = []
        for second in range(1, 301):
            sample = client(120, 0, lost=360, p95=6.5)
            sample["rtt_ms"] = 80.0 if second % 10 == 0 else 4.0
            points.append(dict(t=float(second), send_fps=120.0, update_fps=118.0, video_mbps=48.0,
                               p95_ms=9.0, present_lag_p95_ms=None, client=sample))
        page = await self.render(behind=False, active=False, points=points)
        chart = page.locator(".session-timeline")
        await expect(chart.get_by_role("heading", name="Итог сеанса")).to_be_visible()
        await expect(chart.locator("[data-verdict=loss]")).to_contain_text("Сеть теряет 3 % пакетов видео")
        await expect(chart.locator("[data-verdict=rtt]")).to_contain_text("до 80 мс при обычных 4 мс")
        await expect(chart.locator("[data-verdict]")).to_have_count(2)

    async def test_a_decoder_that_holds_frames_back_is_named(self):
        # A television took every frame and put out a quarter of them for whole sessions:
        # nothing lost, nothing discarded, and only the timeline knew.
        def stream(decoded, drops=0, sent=120.0):
            return [dict(t=float(second), send_fps=sent, update_fps=sent, video_mbps=8.0, p95_ms=9.0,
                         present_lag_p95_ms=None, client=client(decoded, drops))
                    for second in range(1, 121)]

        page = await self.render(behind=False, active=False, points=stream(30))
        chart = page.locator(".session-timeline")
        await expect(chart.locator("[data-verdict=shown]")).to_contain_text(
            "Декодер клиента выдаёт 30 из 120 кадров в секунду")
        await expect(chart.locator("[data-verdict]")).to_have_count(1)
        # Frames the client discards itself are the other finding.
        page = await self.render(behind=False, active=False, points=stream(30, drops=90))
        chart = page.locator(".session-timeline")
        await expect(chart.locator("[data-verdict=decoder]")).to_have_count(1)
        await expect(chart.locator("[data-verdict=shown]")).to_have_count(0)
        # A still desktop is a few frames a second: a few of a few is no finding.
        page = await self.render(behind=False, active=False, points=stream(2, sent=5.0))
        chart = page.locator(".session-timeline")
        await expect(chart.locator(".timeline-row").first).to_be_visible()
        await expect(chart.locator("[data-verdict]")).to_have_count(0)

    async def test_a_screen_whose_rate_the_stream_does_not_divide_is_named(self):
        # A 75 Hz monitor in a 60 FPS stream: nothing lost and nothing late, and motion
        # stutters all the same. The label is the host's, which the panel translates.
        def stream(updates):
            return [dict(t=float(second), send_fps=60.0, update_fps=updates, video_mbps=8.0, p95_ms=9.0,
                         present_lag_p95_ms=None, client=client(60, 0))
                    for second in range(1, 121)]

        monitor = dict(fps=60, screen="DISPLAY1 · 1920×1080 · 75 Hz")
        page = await self.render(behind=False, active=False, points=stream(60.0), **monitor)
        chart = page.locator(".session-timeline")
        await expect(chart.locator("[data-verdict=rate]")).to_contain_text(
            "Экран хоста обновляется 75 раз в секунду, а трансляция идёт на 60 кадрах в секунду")
        await expect(chart.locator("[data-verdict=rate]")).to_contain_text("«Применять разрешение и частоту Moonlight»")
        await expect(chart.locator("[data-verdict]")).to_have_count(1)
        # A host that cannot change the mode of a screen is told what is left to do.
        page = await self.render(behind=False, active=False, points=stream(60.0), **monitor,
                                 capabilities=dict(match_mode=False, virtual_display=None))
        chart = page.locator(".session-timeline")
        await expect(chart.locator("[data-verdict=rate]")).to_contain_text("выберите такую частоту кадров в клиенте")
        # A still desktop shows no motion to stutter.
        page = await self.render(behind=False, active=False, points=stream(3.0), **monitor)
        chart = page.locator(".session-timeline")
        await expect(chart.locator(".timeline-row").first).to_be_visible()
        await expect(chart.locator("[data-verdict]")).to_have_count(0)
        # 120 Hz holds two refreshes for every frame of 60, and 59 Hz is 59.94.
        for fitting in ("DISPLAY1 · 1920×1080 · 120 Hz", "DISPLAY1 · 1920×1080 · 59 Hz", "portal · 1920×1080"):
            page = await self.render(behind=False, active=False, points=stream(60.0), fps=60, screen=fitting)
            chart = page.locator(".session-timeline")
            await expect(chart.locator(".timeline-row").first).to_be_visible()
            await expect(chart.locator("[data-verdict]")).to_have_count(0)

    async def test_a_client_that_keeps_up_gets_no_advice(self):
        page = await self.render(behind=False)
        chart = page.locator(".session-timeline")
        await expect(chart.locator(".timeline-row").first).to_be_visible()
        await expect(chart.locator(".notice")).to_have_count(0)


if __name__ == "__main__":
    unittest.main()
