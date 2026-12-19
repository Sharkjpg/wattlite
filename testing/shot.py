# Run a command in a pty, then draw the final screen to a PNG. Box and block
# characters are drawn as shapes so the picture is pixel-aligned like a terminal.
import os, pty, sys, time, select, struct, fcntl, termios, signal, pyte
from PIL import Image, ImageDraw, ImageFont
cols, rows, secs, out = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
cmd = sys.argv[5:]
pid, fd = pty.fork()
if pid == 0: os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0)); os.kill(pid, signal.SIGWINCH)
scr = pyte.Screen(cols, rows); st = pyte.ByteStream(scr); end = time.time() + secs
while time.time() < end:
    if select.select([fd], [], [], 0.1)[0]:
        try: st.feed(os.read(fd, 65536))
        except OSError: break
os.write(fd, b'q'); time.sleep(0.3); os.waitpid(pid, 0)
S = 2  # supersample
CW, CH, PAD = 10 * S, 21 * S, 18 * S
BG = (17, 18, 27)
font = ImageFont.truetype('/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf', 16 * S)
bold = ImageFont.truetype('/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf', 16 * S)
img = Image.new('RGB', (cols * CW + 2 * PAD, rows * CH + 2 * PAD), BG); d = ImageDraw.Draw(img)
def color(c):
    if c in (None, 'default'): return (222, 224, 240)
    if len(c) == 6: return tuple(int(c[i:i+2], 16) for i in (0, 2, 4))
    return {'white': (230, 230, 240), 'black': (0, 0, 0)}.get(c, (222, 224, 240))
LW = 2 * S
for y in range(rows):
    for x in range(cols):
        ch = scr.buffer[y][x]; c = ch.data; col = color(ch.fg)
        x0, y0 = PAD + x * CW, PAD + y * CH; x1, y1 = x0 + CW, y0 + CH; mx, my = x0 + CW // 2, y0 + CH // 2
        if c == ' ' or c == '': continue
        if c == '█': d.rectangle([x0, y0, x1 - 1, y1 - 1], fill=col)
        elif '▁' <= c <= '▇': k = ord(c) - ord('▁') + 1; d.rectangle([x0, y1 - CH * k // 8, x1 - 1, y1 - 1], fill=col)
        elif '▉' <= c <= '▏': k = 8 - (ord(c) - ord('▉') + 1); d.rectangle([x0, y0, x0 + CW * k // 8 - 1, y1 - 1], fill=col)
        elif c == '─': d.rectangle([x0, my - LW // 2, x1, my + LW // 2 - 1], fill=col)
        elif c == '│': d.rectangle([mx - LW // 2, y0, mx + LW // 2 - 1, y1], fill=col)
        elif c in '╭╮╰╯├┤':
            r = CW // 2
            if c in '├┤':
                d.rectangle([mx - LW // 2, y0, mx + LW // 2 - 1, y1], fill=col)
                d.rectangle([mx if c == '├' else x0, my - LW // 2, x1 if c == '├' else mx, my + LW // 2 - 1], fill=col)
            else:
                right = c in '╭╰'; down = c in '╭╮'
                cx = mx + (r if right else -r); cy = my + (r if down else -r)
                start = {'╭': 180, '╮': 270, '╰': 90, '╯': 0}[c]
                d.arc([cx - r, cy - r, cx + r, cy + r], start, start + 90, fill=col, width=LW)
                d.rectangle([mx + (r if right else -r) if right else x0, my - LW // 2, x1 if right else mx - r, my + LW // 2 - 1], fill=col)
                d.rectangle([mx - LW // 2, my + r if down else y0, mx + LW // 2 - 1, y1 if down else my - r], fill=col)
        else: d.text((x0, y0 + 2 * S), c, font=bold if ch.bold else font, fill=col)
img = img.resize((img.width // S, img.height // S), Image.LANCZOS)
img.save(out); print(out, img.size)
