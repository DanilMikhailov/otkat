// Жидкое стекло.
//
// Свет от экрана идёт к глазу сквозь пластину с выпуклой кромкой. На плоской середине луч не
// отклоняется, а на кромке преломляется по закону Снеллиуса, поэтому у края видно то, что лежит
// глубже под панелью. Красный, зелёный и синий преломляются чуть по-разному: отсюда цветная кайма.

cbuffer Frame : register(b0)
{
    float2 window;    // размер окна, пиксели
    float2 origin;    // его левый верхний угол на экране
    float2 screen;    // размер экрана; ноль — картинки экрана нет
    float unit;       // пикселей в одной точке макета
    float index;      // показатель преломления; меньше единицы — стекло матовое, и это его плотность от 0 до −1
    float4 panel;     // центр и полуразмеры панели
    float2 light;     // направление на источник света
    float shown;      // 0…1, панель появляется
    float day;        // 0 — тёмное стекло и белые буквы, 1 — светлое и тёмные
    float4 form;      // скругление панели в точках и во сколько раз её кромка уже обычной
    // По три строки на каплю: (центр, полуразмеры), (нажатие, ширина кромки, осветление, увеличение), (радиус углов).
    float4 drop[48];
};

Texture2D first : register(t0);
Texture2D second : register(t1);
Texture2D third : register(t2);
SamplerState soft : register(s0); // билинейная выборка, за краем повторяется крайний пиксель

float4 vs(uint id : SV_VertexID) : SV_Position
{
    return float4(id == 1 ? 3 : -1, id == 2 ? -3 : 1, 0, 1); // один треугольник на всё окно
}

// --- экран под окном ---------------------------------------------------------------------------

float3 behind(float2 p)
{
    if (screen.x < 1)
    {
        // Запись не идёт, картинки нет: спокойный запасной фон.
        float2 q = p / window;
        return lerp(float3(0.16, 0.20, 0.27), float3(0.30, 0.25, 0.33), saturate(q.x * 0.4 + q.y * 0.6));
    }
    return first.SampleLevel(soft, (origin + p) / screen, 0).rgb;
}

// Уменьшение вчетверо: среднее по квадрату 4×4.
float4 shrink(float4 at : SV_Position) : SV_Target
{
    float2 p = at.xy * 4;
    return float4((behind(p + float2(-1, -1)) + behind(p + float2(1, -1))
                 + behind(p + float2(-1, 1)) + behind(p + float2(1, 1))) / 4, 1);
}

float4 blur(float2 at, float2 way)
{
    float3 sum = 0;
    float total = 0;
    for (int i = -9; i <= 9; i++)
    {
        float weight = exp(-i * i / 26.0);
        sum += weight * first.SampleLevel(soft, (at + way * i * unit * 0.45) * 4 / window, 0).rgb;
        total += weight;
    }
    return float4(sum / total, 1);
}

float4 blur_x(float4 at : SV_Position) : SV_Target { return blur(at.xy, float2(1, 0)); }
float4 blur_y(float4 at : SV_Position) : SV_Target { return blur(at.xy, float2(0, 1)); }

// Средняя яркость под панелью одним пикселем: по ней программа выбирает тёмное или светлое стекло.
float4 measure(float4 at : SV_Position) : SV_Target
{
    float sum = 0;
    for (int i = 0; i < 64; i++)
    {
        float2 q = (float2(i % 8, i / 8) + 0.5) / 4 - 1; // сетка 8×8 по площади панели
        float3 c = first.SampleLevel(soft, (panel.xy + q * panel.zw) / window, 0).rgb;
        sum += dot(c, float3(0.2126, 0.7152, 0.0722));
    }
    return sum / 64;
}

// --- форма и оптика ----------------------------------------------------------------------------

// Расстояние до края скруглённого прямоугольника, внутри отрицательное.
// При power > 2 углы мягче окружности, как у гальки.
float edge(float2 p, float2 half_size, float radius, float power)
{
    float2 q = abs(p) - half_size + radius;
    float2 m = max(q, 0);
    return pow(pow(m.x, power) + pow(m.y, power), 1 / power) + min(max(q.x, q.y), 0) - radius;
}

// Направление наружу, поперёк края.
float2 outward(float2 p, float2 half_size, float radius, float power)
{
    float2 e = float2(0.5, 0);
    float2 g = float2(edge(p + e.xy, half_size, radius, power) - edge(p - e.xy, half_size, radius, power),
                      edge(p + e.yx, half_size, radius, power) - edge(p - e.yx, half_size, radius, power));
    return g / max(length(g), 1e-4);
}

// На сколько пикселей внутрь уводит луч стекло с показателем n на расстоянии t от края.
// Профиль кромки h = (1 − u⁴)^¼: u = 1 на самом краю и 0 там, где стекло уже плоское.
float bend(float t, float width, float thickness, float n)
{
    float u = 1 - saturate(t / width);
    float h = pow(max(1 - u * u * u * u, 1e-4), 0.25);
    float slope = u * u * u / (h * h * h) * thickness / width; // тангенс угла падения
    float sine = slope / sqrt(1 + slope * slope);
    float turn = asin(sine) - asin(sine / n); // Снеллиус: sin a = n · sin b
    return tan(turn) * thickness * (0.3 + 0.7 * h);
}

float3 spread(float n) // показатели для красного, зелёного и синего
{
    return n + (n - 1) * float3(-0.07, 0, 0.07);
}

float brightness(float3 c) { return dot(c * c, float3(0.2126, 0.7152, 0.0722)); }

// Приглушает яркое ровно настолько, чтобы белые буквы читались на любом фоне. Тёмное не трогает.
float3 calm(float3 c, float limit)
{
    float l = max(brightness(c), 1e-4);
    c *= sqrt(limit * (1 - exp(-l / limit)) / l);
    return max(lerp(dot(c, 1.0 / 3), c, 1.35), 0);
}

// Наоборот, добавляет белого ровно столько, чтобы читались тёмные буквы. Светлое почти не трогает.
float3 milk(float3 c, float least, float base)
{
    float l = brightness(c);
    float now = sqrt(l), wanted = sqrt(pow(l * l * l + least * least * least, 1.0 / 3));
    return lerp(c, 1, max((wanted - now) / max(1 - now, 0.05), base));
}

// Блики: тонкая линия по кромке ярче там, где она смотрит на свет или прямо от него.
float gleam(float t, float2 out_way)
{
    float facing = dot(out_way, light);
    float glow = pow(saturate(facing), 3) + 0.55 * pow(saturate(-facing), 3);
    float thin = smoothstep(2.2 * unit, 0.4 * unit, t);
    return thin * (0.16 + 0.95 * glow) + exp(-t / (7 * unit)) * 0.16 * glow;
}

// --- панель ------------------------------------------------------------------------------------

static const float POWER = 2.5;

// Матовое стекло плоское: не преломляет и не бликует, а только рассеивает.
float3 frosted(float2 at, float t)
{
    float dense = -index;
    float3 c = 0;
    for (int i = 0; i < 16; i++)
    {
        // Точки по спирали: и так размытая картинка расплывается ещё сильнее.
        float turn = i * 2.4, far = sqrt((i + 0.5) / 16) * (4 + 44 * dense) * unit;
        c += second.SampleLevel(soft, (at + far * float2(cos(turn), sin(turn))) / window, 0).rgb / 16;
    }
    float3 dark = lerp(calm(c, 0.10), float3(0.10, 0.10, 0.13), 0.25 + 0.5 * dense);
    float3 bright = lerp(milk(c, 0.42, 0.3), float3(0.95, 0.95, 0.97), 0.25 + 0.5 * dense);
    c = lerp(dark, bright, day);
    c += (frac(sin(dot(floor(at), float2(12.9898, 78.233))) * 43758.5453) - 0.5) * 0.018; // зерно
    return c + 0.10 * smoothstep(1.6 * unit, 0.6 * unit, t); // тонкий кант
}

// first — экран, second — он же размытый, third — надписи.
float4 slab(float4 at : SV_Position) : SV_Target
{
    float2 p = (at.xy - panel.xy) / lerp(0.94, 1, shown);
    float radius = form.x * unit, k = form.y * unit;
    float d = edge(p, panel.zw, radius, POWER);
    float cover = saturate(0.5 - d);

    float below = max(edge(p - float2(0, 9 * k), panel.zw - 5 * k, radius, POWER), 0) / (17 * k);
    float shade = 0.34 * exp(-below * below);

    float3 c = 0;
    if (cover > 0)
    {
        float t = max(-d, 0);
        float2 out_way = outward(p, panel.zw, radius, POWER);
        float3 n = spread(max(index, 1.0));
        float frost = smoothstep(6 * k, 32 * k, t);
        float2 dome = (at.xy - panel.xy) * 0.14 * (n.g - 1); // вся панель чуть выпуклая и потому увеличивает
        [unroll]
        for (int i = 0; i < 3; i++)
        {
            float2 q = at.xy - dome - out_way * bend(t, 50 * k, 105 * k, n[i]);
            float3 clear = behind(q);
            float3 milky = second.SampleLevel(soft, q / window, 0).rgb;
            c[i] = lerp(clear, milky, 0.1 + 0.9 * frost)[i];
        }
        float inside = smoothstep(0, 30 * k, t); // надписи начинаются ровно там, где стекло уже спокойное
        float3 dark = calm(c, lerp(0.42, 0.10, inside)) + 0.03;
        float3 bright = milk(c, 0.32 * inside, 0.2 * inside) * (1 - 0.3 * exp(-t / (4 * unit)));
        c = lerp(dark, bright, day);
        c += 0.035 * saturate(0.5 + 0.5 * dot(p / panel.zw, light)); // отсвет со стороны источника
        c += gleam(t, out_way) * (0.55 + 0.45 * c);
        if (index < 1)
            c = frosted(at.xy, t);

        float4 ink = third.SampleLevel(soft, (p + panel.xy) / window, 0);
        c = c * (1 - ink.a) + ink.rgb;
    }
    return float4(c * cover, cover + (1 - cover) * shade) * shown;
}

// --- капли: ползунки, переключатели, кнопка ------------------------------------------------------

// first — готовая панель. Капля преломляет её вместе с надписями и дорожками.
float4 drops(float4 at : SV_Position) : SV_Target
{
    float4 c = first.SampleLevel(soft, at.xy / window, 0);
    float3 n = spread(max(index, 1.0));
    for (int i = 0; i < 16; i++)
    {
        float4 shape = drop[i * 3];
        float press = drop[i * 3 + 1].x, width = drop[i * 3 + 1].y;
        float lift = drop[i * 3 + 1].z, zoom = drop[i * 3 + 1].w;
        float2 p = at.xy - shape.xy;
        float r = min(min(shape.z, shape.w), drop[i * 3 + 2].x);
        if (r <= 0 || any(abs(p) > shape.zw + 14 * unit))
            continue;
        float d = edge(p, shape.zw, r, 2);
        float cover = saturate(0.5 - d);

        float below = max(edge(p - float2(0, 2.5 * unit), shape.zw, r, 2), 0) / (5 * unit);
        c.rgb *= 1 - 0.28 * exp(-below * below) * (1 - cover);

        if (cover > 0)
        {
            float t = max(-d, 0);
            float2 out_way = outward(p, shape.zw, r, 2);
            float3 b = 0;
            [unroll]
            for (int k = 0; k < 3; k++)
            {
                float2 q = at.xy - out_way * bend(t, width, width * 1.2, n[k]);
                q = lerp(q, shape.xy, zoom); // под пальцем капля работает как лупа
                b[k] = first.SampleLevel(soft, q / window, 0)[k];
            }
            b = b * (1 + 0.12 * press) + lift;
            if (index < 1)
            {
                // Бегунки сплошные, а под надписями капля лишь чуть светлее панели.
                b = lerp(b, 0.96, lift > 0.05 ? 0.92 : 0.10) + 0.10 * smoothstep(1.6 * unit, 0.6 * unit, t);
            }
            else
                b += gleam(t, out_way) * (0.7 + 0.3 * b);
            c.rgb = lerp(c.rgb, b * c.a, cover);
        }
    }
    return c;
}
