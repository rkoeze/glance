/* tslint:disable */
/* eslint-disable */

export class Decoded {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    prepare(value: any): Prepared;
}

export class Header {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    decode(bytes: Uint8Array): Decoded;
    metadata(): any;
    prepare(bytes: Uint8Array, value: any): Prepared;
    validate(value: any): void;
    readonly needed: number;
}

export class Prepared {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    compatible(saved: string, current: string, value: any): boolean;
    info(): any;
    toOriginalRegion(rect: any): any;
    readonly bytes: Uint8Array;
}

export function inspect(prefix: Uint8Array | number[], file_len: number): Header;
