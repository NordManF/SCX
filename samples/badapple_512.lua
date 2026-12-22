-- Bad Apple 64x64 (DisplayVideos/BadApple64x64_BW.json) upscaled to a square
-- display of any size divisible by 64 (512x512 -> 8x8 block per video pixel).

-- File path to video here, check out DisplayVideos folder!
local videoData = sm.json.open("$CONTENT_DATA/DisplayVideos/BadApple64x64_BW.json")

local fps = 30
local VIDEO_SIZE = 64 -- the JSON data is encoded as 64x64

local math_floor = math.floor

local display = sc.getDisplays()[1]
assert(display, "Display not found! Make sure you have connected a Display to the computer!")

local width, height = display.getDimensions()
assert(width == height and width % VIDEO_SIZE == 0,
    "Invalid Display Resolution! Use a square display divisible by 64 (512x512, 1024x1024)")
local scale = math_floor(width / VIDEO_SIZE)

local frameCount = 0
local frameIncrementAmount = fps / 40
local pixelCounter = 1

local whiteColor = sm.color.new(1, 1, 1)

-- Turns a coordinate number that is stored in the json into x and y
function indexToCoordinate(index, width)
    return (index - 1) % width + 1, math_floor((index - 1) / width) + 1
end

-- Renders a frame by parsing video data structure
function renderFrame()
    local drawFilledRect = display.drawFilledRect

    local length = videoData[pixelCounter]
    if not length then
        pixelCounter = 1
        length = videoData[pixelCounter]
    end

    pixelCounter = pixelCounter + 1

    if length == 0 then return end

    for _ = 1, length do
        local x, y = indexToCoordinate(videoData[pixelCounter], VIDEO_SIZE)
        pixelCounter = pixelCounter + 1

        local sx, sy = indexToCoordinate(videoData[pixelCounter], VIDEO_SIZE)
        pixelCounter = pixelCounter + 1

        drawFilledRect(
            (x - 1) * scale + 1,
            (y - 1) * scale + 1,
            sx * scale,
            sy * scale,
            whiteColor)
    end
end

function onUpdate()
    -- Times the update according with the fps specified
    if math_floor(frameCount) ~= math_floor(frameCount - frameIncrementAmount) then
        display.clear()
        renderFrame()
        display.update()
    end

    frameCount = frameCount + frameIncrementAmount
end

function onDestroy()
    display.clear()
    display.update()
end
