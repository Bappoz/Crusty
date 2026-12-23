#include <stdio.h>
#include <stdlib.h>
int main(){char c[50]; int i; int j; int n=0; for(i=0;i<50;i++) c[i]=1; for(i=2;i<50;i++){ if(c[i]){ n++; for(j=i+i;j<50;j+=i) c[j]=0; } } printf("%d\n",n); return 0;}