"""由每套配色的几个输入推导出 GPUI Kit 主题文件：python3 tools/gen_theme.py > themes/roundtrip.json"""
import json, math

def oklch(l, c, h, a=None):
    x, y = c * math.cos(math.radians(h)), c * math.sin(math.radians(h))
    L, M, S = (l + .3963377774*x + .2158037573*y)**3, (l - .1055613458*x - .0638541728*y)**3, (l - .0894841775*x - 1.291485548*y)**3
    rgb = [4.0767416621*L - 3.3077115913*M + .2309699292*S, -1.2684380046*L + 2.6097574011*M - .3413193965*S, -.0041960863*L - .7034186147*M + 1.707614701*S]
    f = lambda v: 12.92*v if v <= .0031308 else 1.055*v**(1/2.4) - .055
    out = [round(255*min(1, max(0, f(max(0, v))))) for v in rgb]
    return '#' + ''.join(f'{v:02x}' for v in out + ([round(a*255)] if a is not None else []))

def seed(hexa):
    r, g, b = [(lambda v: v/12.92 if v <= .04045 else ((v+.055)/1.055)**2.4)(int(hexa[i:i+2], 16)/255) for i in (1, 3, 5)]
    L, M, S = [v**(1/3) for v in (.4122214708*r + .5363325363*g + .0514459929*b, .2119034982*r + .6806995451*g + .1073969566*b, .0883024619*r + .2817188376*g + .6299787005*b)]
    x, y = 1.9779984951*L - 2.428592205*M + .4505937099*S, .0259040371*L + .7827717662*M - .808675766*S
    return math.hypot(x, y), math.degrees(math.atan2(y, x)) % 360

# 名称: 强调色, 底色, 底色浓度, 墨色按钮, 深色明度偏移（None 表示深浅都有）
S = {'石墨': ('#3657d6', '#56708c', .004, True, None), '松林': ('#1f7a55', '#4f7a63', .012, False, None), '海港': ('#1d6c9e', '#4d7690', .012, False, None),
     '陶土': ('#b0502f', '#96705c', .011, False, None), '梅子': ('#8d3a6b', '#83647a', .012, False, None), '系统蓝': ('#0067d6', '#777777', 0, False, None),
     '极夜': ('#7f9cf0', '#56708c', .004, True, -.115), '柔灰': ('#c9a26b', '#7b7466', .006, True, .05)}

def make(name, dark):
    acc, base, c, ink, dl = S[name]; dl = dl or 0
    (ac, ah), (_, h) = seed(acc), seed(base)
    t = lambda light, night, k=1: oklch((night + dl) if dark else light, c*k, h)
    shell, win, field, pop = t(.947, .19), t(.995, .246, 1 if dark else .25), t(.972, .212, 1 if dark else .6), t(1, .305, 1 if dark else 0)
    fg, dim = oklch(.93 if dark else .24, c, h), oklch(.735 if dark else .495, c, h)
    al = lambda d, l: oklch(.95, c, h, d) if dark else oklch(.24, c, h, l)
    line, hover, sel = al(.09, .1), al(.07, .055), al(.12, .09)
    accent = oklch(.77 if dark else .49, ac*(.75 if dark else 1), ah)
    m = .08 if ink else 1
    b = (.94 if dark else .25) if ink else (.8 if dark else .47)
    btn = lambda d: oklch(b + d, ac*m*(.75 if dark else 1), ah)
    on = oklch(.2, ac*.2, ah) if dark else '#ffffff'
    ok, bad, warn, vio, tea = ('#74cc9c', '#f58f85', '#e0b06c', '#bda6e6', '#79c3ce') if dark else ('#1b7048', '#b5342b', '#8f5610', '#6a4a9c', '#1b6673')
    soft = oklch(.34 if dark else .93, ac*(.45 if dark else .25), ah)
    clear = win[:7] + '00'
    colors = {'background': win, 'foreground': fg, 'border': line, 'input.border': line, 'ring': accent, 'caret': fg, 'selection.background': accent + '40',
        'muted.background': field, 'muted.foreground': dim, 'accent.background': hover, 'accent.foreground': fg, 'popover.background': pop, 'popover.foreground': fg,
        'primary.background': btn(0), 'primary.hover.background': btn(-.05 if dark else .06), 'primary.active.background': btn(-.1 if dark else .1), 'primary.foreground': on,
        'secondary.background': field, 'secondary.hover.background': sel, 'secondary.active.background': sel, 'secondary.foreground': fg,
        'title_bar.background': shell, 'title_bar.border': shell, 'sidebar.background': shell, 'sidebar.border': shell, 'sidebar.foreground': fg, 'sidebar.accent.background': sel, 'sidebar.accent.foreground': fg,
        'list.background': clear, 'list.hover.background': hover, 'list.active.background': sel, 'list.active.border': clear, 'list.even.background': clear,
        'tab.background': clear, 'tab.foreground': dim, 'tab.active.background': pop, 'tab.active.foreground': fg, 'tab_bar.background': clear, 'tab_bar.segmented.background': t(.93, .165),
        'link': accent, 'link.hover': accent, 'link.active': accent, 'scrollbar.background': clear, 'scrollbar.thumb.background': sel, 'scrollbar.thumb.hover.background': dim + '80',
        'success.background': ok, 'danger.background': bad, 'warning.background': warn, 'info.background': accent, 'drag.border': accent,
        'base.green': ok, 'base.red': bad, 'base.yellow': warn, 'base.magenta': vio, 'base.cyan': tea, 'base.blue': accent}
    syn = {'property': accent, 'string': ok, 'number': warn, 'boolean': vio, 'constant': vio, 'punctuation': dim}
    return {'name': f'{name} {"深色" if dark else "浅色"}', 'mode': 'dark' if dark else 'light', 'radius': 7, 'radius.lg': 9, 'shadow': True, 'font.size': 15, 'mono_font.size': 12.5, 'colors': colors,
        'highlight': {'editor.background': win, 'editor.foreground': fg, 'editor.line_number': dim + 'a6', 'editor.active_line_number': dim, 'editor.active_line.background': hover, 'syntax': {k: {'color': v} for k, v in syn.items()}}}

themes = [make(n, d) for n in S for d in (False, True) if d or S[n][4] is None]
print(json.dumps({'name': 'Roundtrip', 'author': 'Roundtrip', 'themes': themes}, ensure_ascii=False, indent=1))
