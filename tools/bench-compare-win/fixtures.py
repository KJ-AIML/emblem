"""The pages of the Spaces memory benchmark (#114), made from a seed, and the loopback server that serves them.

`page(n, seed, first)` is the same text, byte for byte, for the same arguments. No two pages of a run share content, so no engine
can keep one copy for two tabs. A page tells the server what happens to it (`/ev?...`): the harness reads those reports, not the
window, so both browsers are judged by the same words from the same script.
"""
import http.server
import random
import threading
import time
import urllib.parse

KINDS = ["images", "dom", "canvas", "table", "memory"]
SCROLL_TO = 1200

# r() is a 31-bit linear generator, so a page's content depends on its seed only.
SCRIPT = {
    "static": "",
    "video": """
const v=document.createElement('video');v.src='/video.mp4';v.muted=v.loop=true;v.width=1200;document.body.prepend(v);
await v.play();setInterval(()=>say('video',{frames:v.getVideoPlaybackQuality().totalVideoFrames,paused:v.paused}),10000);""",
    "images": """
for(let i=0;i<6;i++){const c=document.createElement('canvas');c.width=1200;c.height=800;const x=c.getContext('2d'),
d=x.createImageData(1200,800);for(let p=0;p<d.data.length;p++)d.data[p]=r()*256;x.putImageData(d,0,0);
const g=new Image;g.src=c.toDataURL('image/jpeg',.8);g.width=600;await g.decode();document.body.append(g)}""",
    "dom": """
for(let i=0;i<6000;i++){const e=document.createElement('div');e.textContent='row '+i+' '+r();e.onclick=()=>i;
document.body.append(e)}""",
    "canvas": """
for(let i=0;i<3;i++){const c=document.createElement('canvas');c.width=1600;c.height=1000;const x=c.getContext('2d');
for(let j=0;j<3000;j++){x.fillStyle='hsl('+r()*360+' 60% 50%)';x.fillRect(r()*1600,r()*1000,40,40)}document.body.append(c)}""",
    "table": """
const t=document.createElement('table');for(let i=0;i<1500;i++){const w=t.insertRow();
for(let j=0;j<8;j++)w.insertCell().textContent=r()*1e6|0}document.body.append(t)""",
    "memory": """
window.keep=[];for(let i=0;i<24;i++){const a=new Uint32Array(262144);for(let j=0;j<a.length;j++)a[j]=r()*4294967296;
keep.push(a)}""",
}

PAGE = """<!doctype html><meta charset=utf-8><title>loading</title><style>body{min-height:3000px}</style><body><h1>%(kind)s %(n)d</h1>
<script>
let q=%(start)d;const r=()=>{q=(Math.imul(q,1103515245)+12345)&2147483647;return q/2147483648};
const say=(ev,more)=>fetch('/ev?'+new URLSearchParams({n:%(n)d,ev,y:Math.round(scrollY),w:innerWidth,h:innerHeight,
 dpr:devicePixelRatio,...more})).catch(()=>{});
const frame=()=>new Promise(f=>requestAnimationFrame(f));let ready=false,seq=0;
// Usable: the content is there, the page is visible and two frames were drawn.
async function shown(){const s=++seq;if(!ready||document.hidden)return;await frame();await frame();if(s!==seq||document.hidden)return;
 say('usable');setTimeout(()=>{if(s===seq&&!document.hidden)say('settled')},1000)}
document.addEventListener('visibilitychange',shown);addEventListener('resize',()=>say('size'));
(async()=>{%(body)s
if(%(first)s)scrollTo(0,%(scroll)d);ready=true;document.title='ready-%(n)d';say('ready');shown()})();
</script>"""


def kind(n, scenario):
    if n == 1:
        return "video" if scenario == "video" else "static"
    return KINDS[(n - 2) % len(KINDS)]


def page(n, seed, scenario, first):
    """Page `n`. Only its first load scrolls itself, so a later load is where the browser put it."""
    k = kind(n, scenario)
    start = random.Random(seed * 1000 + n).randrange(1 << 30)
    return (PAGE % dict(kind=k, n=n, start=start, body=SCRIPT[k], first=str(first).lower(), scroll=SCROLL_TO)).encode()


class Server(http.server.ThreadingHTTPServer):
    """Serves one run. `events` holds what the pages said: (clock, name, page, fields)."""

    daemon_threads = True

    def __init__(self, seed, scenario, video=b""):
        super().__init__(("127.0.0.1", 0), Handler)
        self.seed, self.scenario, self.video = seed, scenario, video
        self.loads, self.events, self.news = {}, [], threading.Condition()
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def url(self, n):
        return "http://127.0.0.1:%d/%d" % (self.server_port, n)

    def handle_error(self, *_):
        pass  # A browser that closes drops its connections.

    def wait(self, name, n, since, timeout=30):
        """The first `name` of page `n` at or after `since`, or None."""
        end = time.perf_counter() + timeout
        with self.news:
            while True:
                for e in self.events:
                    if e[1] == name and e[2] == n and e[0] >= since:
                        return e
                left = end - time.perf_counter()
                if left <= 0:
                    return None
                self.news.wait(left)

    def last(self, name, n):
        with self.news:
            return next((e for e in reversed(self.events) if e[1] == name and e[2] == n), None)


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
        now = time.perf_counter()
        s = self.server
        path = urllib.parse.urlsplit(self.path)
        name = path.path.strip("/")
        if name == "ev":
            f = {k: v[0] for k, v in urllib.parse.parse_qs(path.query).items()}
            with s.news:
                s.events.append((now, f.pop("ev"), int(f.pop("n")), f))
                s.news.notify_all()
            return self.answer(204)
        if name == "video.mp4":
            return self.media(s.video)
        if name.isdigit():
            n = int(name)
            with s.news:
                s.loads[n] = s.loads.get(n, 0) + 1
                first = s.loads[n] == 1
            return self.answer(200, page(n, s.seed, s.scenario, first), "text/html")
        self.answer(404)

    def media(self, body):
        spec = self.headers.get("range", "")
        if not spec.startswith("bytes="):
            return self.answer(200, body, "video/mp4", [("accept-ranges", "bytes")])
        a, _, b = spec[6:].partition("-")
        a, b = int(a or 0), min(int(b or len(body)), len(body) - 1)
        self.answer(206, body[a:b + 1], "video/mp4", [("content-range", "bytes %d-%d/%d" % (a, b, len(body)))])

    def answer(self, code, body=b"", kind="text/plain", more=()):
        self.send_response(code)
        for k, v in (("content-type", kind), ("content-length", str(len(body))), ("cache-control", "no-store"), *more):
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass
