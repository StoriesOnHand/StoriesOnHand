import {createContext} from 'react';

export const MissingRequests=createContext<((id:string,seasons:number[],savedSeries?:{id:number;createdAt:string})=>Promise<boolean>)|null>(null);
