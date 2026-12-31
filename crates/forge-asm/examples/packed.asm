; Tidelight. MMC3, mode 0, 64 KiB PRG and 8 KiB CHR.
; Each .pack borrows free space without advancing the ordinary cursor.
; Assemble with forge build packed.asm --mapper mmc3 --prg 64 --chr 8 --opcodes official
.pack zp
r6: .res 1
r7: .res 1
color: .res 1
proof6: .res 1
proof7: .res 1
.endpack

; Leave short holes before two explicitly placed data bytes. The routines
; will use those holes. The two other banks provide restoration witnesses.
.bank 0,$8008
.byte $01
.bank 1,$a008
.byte $02
.bank 4,$8000
.byte $44
.bank 5,$a000
.byte $55

.bank 7,$e000
reset:
    sei
    cld
    ldx #$ff
    txs
    inx
    stx $2000
    stx $2001
    stx $4010
    stx $4015
    lda #$40
    sta $4017
    bit $2002
@warm:
    bit $2002
    bpl @warm
@warm2:
    bit $2002
    bpl @warm2

    lda #6
    sta $8000
    lda #4
    sta $8001
    sta r6
    lda #7
    sta $8000
    lda #5
    sta $8001
    sta r7

calls_begin:
    .farcall brighten,r6
calls_middle:
    .farcall tint,r7
calls_end:
    lda $8000
    sta proof6
    lda $a000
    sta proof7
    lda #$20
    sta $2006
    lda #0
    sta $2006
    ldx #4
    ldy #0
@clear:
    sta $2007
    iny
    bne @clear
    dex
    bne @clear
    lda #$3f
    sta $2006
    stx $2006
    lda palette
    sta $2007
    lda color
    sta $2007
    lda palette+1
    sta $2007
    lda palette+2
    sta $2007
    stx $2005
    stx $2005
    stx $2000
    lda #$0a
    sta $2001
ready:
    jmp ready
irq:
    rti
.vectors irq,reset,irq

.pack fixed,16,page
palette: .byte $0f,$21,$31
.endpack

.pack switch
brighten:
    lda #$21
    clc
    adc #1
    sta color
    rts
.endpack

.pack switch_a
tint:
    lda color
    eor #$0b
    sta color
    rts
.endpack

; The nametable is cleared dynamically. Keep its tile even though the CPU
; never loads the label as an operand. The PPU requires exactly CHR slot 0.
.retain wave
.pack chr,16,discard
wave:
    .byte $00,$18,$24,$42,$81,$00,$00,$00
    .byte $18,$24,$42,$81,$00,$00,$81,$42
.assert bank(wave)==0
.assert wave==0
.endpack

; A superseded pattern contributes no bytes until explicitly referenced.
.pack chr,16,discard
old_pattern: .res 16,$a5
.endpack
.assert bank(brighten)==0
.assert bank(tint)==1
