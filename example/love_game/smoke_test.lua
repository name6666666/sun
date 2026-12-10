-- 临时冒烟测试：用假的 love 表跑一遍生成的 main.lua，检查有没有运行时错误。
local texts = {}
local bad = {}

local function stub(name)
    return function(...) end
end

love = {
    window = { setMode = stub(), setTitle = stub() },
    event = { quit = function() print("[quit]") end },
    keyboard = { isDown = function(k) return keys[k] == true end },
    math = {
        random = function(a, b)
            if a and b then return math.random(a, b) end
            if a then return math.random(a) end
            return math.random()
        end,
        setRandomSeed = function(s) math.randomseed(s) end,
    },
}

love.graphics = {
    setBackgroundColor = stub(),
    clear = stub(),
    setFont = stub(),
    setBlendMode = function(mode)
        if mode ~= "add" and mode ~= "alpha" then bad[#bad + 1] = "blendmode " .. tostring(mode) end
    end,
    newFont = function(n) return { size = n } end,
    setColor = function(r, g, b, a)
        if type(r) ~= "number" or type(g) ~= "number" or type(b) ~= "number" then
            bad[#bad + 1] = "setColor 参数不是数字"
        end
    end,
    circle = function(mode, x, y, r)
        if mode ~= "fill" and mode ~= "line" then bad[#bad + 1] = "circle mode " .. tostring(mode) end
        if type(x) ~= "number" or type(y) ~= "number" or type(r) ~= "number" then
            bad[#bad + 1] = "circle 参数: " .. tostring(x) .. "," .. tostring(y) .. "," .. tostring(r)
        end
    end,
    rectangle = function(mode, x, y, w, h, rx, ry)
        if type(x) ~= "number" or type(y) ~= "number" or type(w) ~= "number" or type(h) ~= "number" then
            bad[#bad + 1] = "rectangle 参数不对"
        end
    end,
    polygon = function(mode, pts)
        if type(pts) ~= "table" then bad[#bad + 1] = "polygon 没收到表" return end
        local n = 0
        for k, v in pairs(pts) do
            n = n + 1
            if type(v) ~= "number" then bad[#bad + 1] = "polygon 顶点不是数字" end
        end
        if n ~= 20 then bad[#bad + 1] = "polygon 顶点数 = " .. n end
    end,
    print = function(s) texts[#texts + 1] = "print:" .. tostring(s) end,
    printf = function(s) texts[#texts + 1] = "printf:" .. tostring(s) end,
    push = stub(),
    pop = stub(),
    translate = function(dx, dy)
        if type(dx) ~= "number" or type(dy) ~= "number" then bad[#bad + 1] = "translate 参数" end
    end,
}

keys = {}

assert(loadfile("example/love_game/main.lua"))()
love.load()
love.keypressed("space")
assert(love.update and love.draw and love.keypressed and love.mousepressed, "回调没装全")

local dt = 1 / 60

-- 光栅停在正中间不动：星星随机落，总有一部分正好砸在光栅上。
-- 一局三条命，跑很多局就能覆盖「接住 / 漏掉 / 结束 / 重开」所有分支。
for round = 1, 40 do
    love.keypressed("r")          -- Over 状态下重开；其它状态无副作用
    for frame = 1, 900 do
        love.update(dt)
        if frame % 30 == 0 then love.draw() end
    end
end

love.draw()
love.keypressed("escape")

local seen, order = {}, {}
for _, t in ipairs(texts) do
    if not seen[t] then
        seen[t] = true
        order[#order + 1] = t
    end
end

print("捕获到的 HUD 文本:")
for _, t in ipairs(order) do print("  " .. t) end
if #bad > 0 then
    print("!! 发现 " .. #bad .. " 个问题")
    for _, b in ipairs(bad) do print("   - " .. b) end
    os.exit(1)
end
print("冒烟测试通过：没有运行时错误，绘制参数也都合法")
